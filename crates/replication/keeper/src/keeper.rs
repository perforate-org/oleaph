//! Copying buckets to their places, again and again.

use std::collections::BTreeSet;
use std::io;
use std::time::SystemTime;

use oleaph_objects::{
    Bucket, BucketName, Catalog, Contents, Copied, Copying, Moment, PlaceName, Refused, Store,
};

use crate::head::Head;
use crate::keeper::line::Ended;
use crate::keeper::rack::Rack;
use crate::keeper::source::Shelved;
use crate::page::Identity;
use crate::place::Place;
use crate::place::audit::{Drawn, Finding};
use crate::trouble::Trouble;

pub(crate) mod archiving;
mod filed;
mod gathering;
mod line;
mod packing;
mod rack;
mod source;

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
    rack: Rack,
}

impl<S: Store> Keeper<S> {
    /// A keeper of the buckets of `catalog`, that of the namespace called
    /// `namespace`, which knows `places`. One set of keys seals all it puts:
    /// what is at one place goes to another as it is.
    pub fn new(catalog: Catalog<S>, namespace: String, places: Vec<Place>) -> Self {
        Self {
            catalog,
            namespace,
            rack: Rack::new(places),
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
        self.rack.paid().await
    }

    /// Copies `bucket` to `places`.
    async fn copy(
        &mut self,
        (bucket, record): (&BucketName, &Bucket),
        places: &BTreeSet<PlaceName>,
        now: SystemTime,
    ) -> Report {
        let of = (bucket, record.created());
        let (rested, ended) = match self.kept(of, places, now).await {
            Ok(kept) => kept,
            Err(why) => {
                let failed = |place: &PlaceName| (place.clone(), Err(why.for_another()));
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
            let copied = self
                .note((bucket, record.created(), &place), &head, now)
                .await;
            done.push((place, copied));
        }
        Report {
            bucket: bucket.clone(),
            places: done,
            found,
        }
    }

    /// Has the copies of `bucket`, made at `created`, at `places` hold what it
    /// holds, but those that are not due yet, of which it tells what they held
    /// last.
    async fn kept(
        &mut self,
        (bucket, created): (&BucketName, Moment),
        places: &BTreeSet<PlaceName>,
        now: SystemTime,
    ) -> Result<(Vec<(PlaceName, Copied)>, Ended), Trouble> {
        let copying = Copying::of(&self.catalog);
        let as_of = Moment::of(now);
        let (mut rested, mut ours) = (Vec::new(), Vec::new());
        for place in places.iter().filter_map(|place| self.rack.place(place)) {
            let last = copying.copied(bucket, place.name()).await?;
            let last = match last {
                // One of another bucket of that name says nothing of this one.
                Some(last)
                    if last.bucket == created && !place.files().is_due(last.through, as_of) =>
                {
                    rested.push((place.name().clone(), last));
                    continue;
                }
                last => last,
            };
            let drawn = last.map(|last| Drawn::between(last.through, as_of));
            ours.push((place.clone(), drawn));
        }
        let unknown = places.iter().filter(|name| self.rack.place(name).is_none());
        let unknown: Vec<_> = unknown.map(|it| (it.clone(), Trouble::Unknown)).collect();
        let of = Identity::Bucket {
            namespace: self.namespace.clone(),
            bucket: bucket.clone(),
            created,
        };
        let source = Shelved::new(Contents::of(&self.catalog), bucket);
        let mut ended = self.rack.hold(source, (of, as_of), ours, as_of).await?;
        ended.failed.extend(unknown);
        Ok((rested, ended))
    }

    /// Notes in the catalog what the copy of a bucket at a place, whose head is
    /// `head`, holds.
    async fn note(
        &self,
        (bucket, created, place): (&BucketName, Moment, &PlaceName),
        head: &Head,
        now: SystemTime,
    ) -> Result<Copied, Trouble> {
        let holds = head.holds();
        let through = Moment::of(now).max(holds.through);
        let mut copied = Copied::new(created, through, head.name().to_string());
        copied.objects = holds.objects;
        copied.bytes = holds.bytes;
        copied.lacking = u64::try_from(holds.lacking.len()).unwrap_or(u64::MAX);
        let copying = Copying::of(&self.catalog);
        copying.note((bucket, place), &copied).await?;
        Ok(copied)
    }
}
