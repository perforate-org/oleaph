//! Copying buckets to their places, again and again.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::SystemTime;

use oleaph_objects::{
    Bucket, BucketName, Catalog, Contents, Copied, Copying, Moment, PlaceName, Refused, Store,
};

use crate::head::Head;
use crate::keeper::gathering::Gathering;
use crate::keeper::line::{Ended, Lines};
use crate::page::Identity;
use crate::place::Place;
use crate::place::audit::{Drawn, Finding};
use crate::trouble::Trouble;

mod gathering;
mod line;
mod packing;

/// How the copying of a bucket went at each of its places.
#[derive(Debug)]
#[non_exhaustive]
pub struct Report {
    /// The bucket.
    pub bucket: BucketName,
    /// What the copy at each place holds, or why there is none of now.
    pub places: Vec<(PlaceName, Result<Copied, Trouble>)>,
    /// The files that places lost or damaged, as reading some back found out.
    /// Such a place has a copy of now nevertheless, unless it says otherwise.
    pub found: Vec<Finding>,
}

/// Copies the buckets of a namespace to the places its catalog names for each
/// ([`Copying::keep`]), those it knows.
///
/// Any number may run, for the same buckets too: no file of one has the name
/// of another's. One remembers what it read of the copies, so one that runs
/// on reads little.
///
/// A place where each copy costs a fee may have one less often than a round
/// comes ([`Files::every`](crate::Files::every)).
///
/// Each round reads back a little of what lies at the places, and puts what
/// was lost there again ([`Finding`]).
#[derive(Debug)]
pub struct Keeper<S> {
    catalog: Catalog<S>,
    namespace: String,
    places: BTreeMap<PlaceName, Place>,
    /// The heads of the copies it saw, by folder.
    known: BTreeMap<String, BTreeMap<PlaceName, Arc<Head>>>,
}

impl<S: Store> Keeper<S> {
    /// A keeper of the buckets of `catalog`, that of the namespace called
    /// `namespace`, which knows `places`. One set of keys seals all it puts:
    /// what is at one place goes to another as it is.
    pub fn new(catalog: Catalog<S>, namespace: String, places: Vec<Place>) -> Self {
        let named = places
            .into_iter()
            .map(|place| (place.name().clone(), place));
        Self {
            catalog,
            namespace,
            places: named.collect(),
            known: BTreeMap::new(),
        }
    }

    /// Copies each bucket that is to be copied, as of `now`: how each went.
    ///
    /// # Errors
    ///
    /// When it cannot be read which buckets there are.
    pub async fn round(&mut self, now: SystemTime) -> Result<Vec<Report>, Refused> {
        let mut reports = Vec::new();
        for (bucket, record) in self.catalog.buckets().await? {
            let places = Copying::of(&self.catalog).places(&bucket).await?;
            if !places.is_empty() {
                reports.push(self.copy((&bucket, &record), &places, now).await);
            }
        }
        Ok(reports)
    }

    /// Until when each place is paid for, of those that know.
    pub async fn paid(&self) -> Vec<(PlaceName, io::Result<SystemTime>)> {
        let mut known = Vec::new();
        for (name, place) in &self.places {
            let paid = place.files().paid().await.transpose();
            known.extend(paid.map(|paid| (name.clone(), paid)));
        }
        known
    }

    /// Copies `bucket` to `places`.
    async fn copy(
        &mut self,
        (bucket, record): (&BucketName, &Bucket),
        places: &BTreeSet<PlaceName>,
        now: SystemTime,
    ) -> Report {
        let of = Identity {
            namespace: self.namespace.clone(),
            bucket: bucket.clone(),
            created: record.created(),
        };
        let (rested, ended) = match self.kept(&of, places, now).await {
            Ok(kept) => kept,
            Err(why) => {
                let why = why.to_string();
                let failed = |place: &PlaceName| {
                    let trouble = io::Error::other(why.clone());
                    (place.clone(), Err(trouble.into()))
                };
                return Report {
                    bucket: bucket.clone(),
                    places: places.iter().map(failed).collect(),
                    found: Vec::new(),
                };
            }
        };
        let Ended {
            held,
            failed,
            found,
        } = ended;
        let failed = failed.into_iter();
        let failed = failed.map(|(place, trouble)| (place, Err(trouble)));
        let rested = rested.into_iter().map(|(place, last)| (place, Ok(last)));
        let mut done: Vec<_> = failed.chain(rested).collect();
        for (place, head) in held {
            let copied = self.note((bucket, &place), &head, now).await;
            done.push((place, copied));
        }
        Report {
            bucket: bucket.clone(),
            places: done,
            found,
        }
    }

    /// Has the copies of the bucket `of` at `places` hold what it holds, but
    /// those that are not due yet, of which it tells what they held last.
    async fn kept(
        &mut self,
        of: &Identity,
        places: &BTreeSet<PlaceName>,
        now: SystemTime,
    ) -> Result<(Vec<(PlaceName, Copied)>, Ended), Trouble> {
        let folder = of.folder()?;
        let copying = Copying::of(&self.catalog);
        let as_of = Moment::of(now);
        let (mut rested, mut ours) = (Vec::new(), Vec::new());
        for place in places.iter().filter_map(|place| self.places.get(place)) {
            let last = copying.copied(&of.bucket, place.name()).await?;
            let last = match last {
                // One of another bucket of that name says nothing of this one.
                Some(last)
                    if last.bucket == of.created && !place.files().is_due(last.through, as_of) =>
                {
                    rested.push((place.name().clone(), last));
                    continue;
                }
                last => last,
            };
            let drawn = last.map(|last| Drawn::between(last.through, as_of));
            ours.push((place.clone(), drawn));
        }
        let known = self.known.entry(folder.clone()).or_default();
        let ring = ours.first().map(|(place, _)| Arc::clone(place.ring()));
        let mut lines = Lines::open(ours, &folder, known, as_of).await?;
        for place in places {
            if !self.places.contains_key(place) {
                lines.fail(place.clone(), Trouble::Unknown);
            }
        }
        let Some(ring) = ring else {
            return Ok((rested, lines.end()));
        };
        let contents = Contents::of(&self.catalog);
        let gathering = Gathering::new(&contents, (of.clone(), as_of), (lines, folder), ring);
        let ended = gathering.gather().await?.end();
        known.extend(ended.held.iter().cloned());
        Ok((rested, ended))
    }

    /// Notes in the catalog what the copy of a bucket at a place, whose head is
    /// `head`, holds.
    async fn note(
        &self,
        (bucket, place): (&BucketName, &PlaceName),
        head: &Head,
        now: SystemTime,
    ) -> Result<Copied, Trouble> {
        let holds = head.holds();
        let through = Moment::of(now).max(holds.through);
        let mut copied = Copied::new(holds.created, through, head.name().to_string());
        copied.objects = holds.objects;
        copied.bytes = holds.bytes;
        copied.lacking = u64::try_from(holds.lacking.len()).unwrap_or(u64::MAX);
        let copying = Copying::of(&self.catalog);
        copying.note((bucket, place), &copied).await?;
        Ok(copied)
    }
}
