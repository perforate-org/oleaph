//! Copying buckets to their places, again and again.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::SystemTime;

use oleaph_objects::{
    Bucket, BucketName, Catalog, Copied, Copying, Moment, PlaceName, Refused, Store,
};

use crate::gathering::Gathering;
use crate::head::Head;
use crate::line::{Ended, Lines};
use crate::page::Identity;
use crate::place::Place;
use crate::trouble::Trouble;

/// How the copying of a bucket went at each of its places.
#[derive(Debug)]
#[non_exhaustive]
pub struct Report {
    /// The bucket.
    pub bucket: BucketName,
    /// What the copy at each place holds, or why there is none of now.
    pub places: Vec<(PlaceName, Result<Copied, Trouble>)>,
}

/// Copies the buckets of a namespace to the places its catalog names for each
/// ([`Copying::keep`]), those it knows.
///
/// Any number may run, for the same buckets too: no file of one has the name
/// of another's. One remembers what it read of the copies, so one that runs
/// on reads little.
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
                let places = self.copy((&bucket, &record), &places, now).await;
                reports.push(Report { bucket, places });
            }
        }
        Ok(reports)
    }

    /// Copies `bucket` to `places`.
    async fn copy(
        &mut self,
        (bucket, record): (&BucketName, &Bucket),
        places: &BTreeSet<PlaceName>,
        now: SystemTime,
    ) -> Vec<(PlaceName, Result<Copied, Trouble>)> {
        let of = Identity {
            namespace: self.namespace.clone(),
            bucket: bucket.clone(),
            created: record.created(),
        };
        let Ended { held, failed } = match self.kept(&of, places, now).await {
            Ok(ended) => ended,
            Err(why) => {
                let why = why.to_string();
                let failed = |place: &PlaceName| {
                    let trouble = io::Error::other(why.clone());
                    (place.clone(), Err(trouble.into()))
                };
                return places.iter().map(failed).collect();
            }
        };
        let failed = failed.into_iter();
        let mut done: Vec<_> = failed
            .map(|(place, trouble)| (place, Err(trouble)))
            .collect();
        for (place, head) in held {
            let copied = self.note((bucket, &place), &head, now).await;
            done.push((place, copied));
        }
        done
    }

    /// Has the copies of the bucket `of` at `places` hold what it holds.
    async fn kept(
        &mut self,
        of: &Identity,
        places: &BTreeSet<PlaceName>,
        now: SystemTime,
    ) -> Result<Ended, Trouble> {
        let folder = of.folder()?;
        let known = self.known.entry(folder.clone()).or_default();
        let ours = self.places.values();
        let ours = ours.filter(|place| places.contains(place.name()));
        let ours: Vec<Place> = ours.cloned().collect();
        let ring = ours.first().map(|place| Arc::clone(place.ring()));
        let mut lines = Lines::open(ours, &folder, known).await?;
        for place in places {
            if !self.places.contains_key(place) {
                lines.fail(place.clone(), Trouble::Unknown);
            }
        }
        let Some(ring) = ring else {
            return Ok(lines.end());
        };
        let copying = Copying::of(&self.catalog);
        let as_of = (of.clone(), Moment::of(now));
        let gathering = Gathering::new(&copying, as_of, (lines, folder), ring);
        let ended = gathering.gather().await?.end();
        known.extend(ended.held.iter().cloned());
        Ok(ended)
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
