//! The places a keeper knows, and what it saw there.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::SystemTime;

use oleaph_objects::{Moment, PlaceName};

use crate::head::Head;
use crate::keeper::gathering::Gathering;
use crate::keeper::line::{Ended, Lines};
use crate::keeper::source::Source;
use crate::page::Identity;
use crate::place::audit::Drawn;
use crate::place::{Place, Shelf, aside};
use crate::trouble::Trouble;

/// Some places, by name.
#[derive(Debug)]
pub(crate) struct Rack {
    places: BTreeMap<PlaceName, Place>,
    /// The heads of the copies it saw, by folder.
    known: BTreeMap<String, BTreeMap<PlaceName, Arc<Head>>>,
}

impl Rack {
    pub(crate) fn new(places: Vec<Place>) -> Self {
        let named = places
            .into_iter()
            .map(|place| (place.name().clone(), place));
        Self {
            places: named.collect(),
            known: BTreeMap::new(),
        }
    }

    /// The place `name`, if it is one of them.
    pub(crate) fn place(&self, name: &PlaceName) -> Option<&Place> {
        self.places.get(name)
    }

    /// Each place.
    pub(crate) fn places(&self) -> impl Iterator<Item = &Place> {
        self.places.values()
    }

    /// Until when each place is paid for, of those that know.
    pub(crate) async fn paid(&self) -> Vec<(PlaceName, io::Result<SystemTime>)> {
        let mut known = Vec::new();
        for (name, place) in &self.places {
            let paid = place.files().paid().await.transpose();
            known.extend(paid.map(|paid| (name.clone(), paid)));
        }
        known
    }

    /// What the copy of `of` at `place` holds, if there is one.
    pub(crate) async fn head(
        &mut self,
        of: &Identity,
        place: &Place,
    ) -> io::Result<Option<Arc<Head>>> {
        let folder = of.folder()?;
        let known = self.known.entry(folder.clone()).or_default();
        let (at, before) = (place.clone(), known.get(place.name()).cloned());
        let find = move || Head::find(&Shelf::list(at, folder)?, before.as_ref(), None);
        let head = aside(find).await??;
        known.extend(head.clone().map(|head| (place.name().clone(), head)));
        Ok(head)
    }

    /// Has the copies of `of` at `places` hold what `source` does, as of
    /// `through`. What is given with a place is read back of the copy there.
    pub(crate) async fn hold<S: Source>(
        &mut self,
        source: S,
        (of, through): (Identity, Moment),
        places: Vec<(Place, Option<Drawn>)>,
        now: Moment,
    ) -> Result<Ended, Trouble> {
        let folder = of.folder()?;
        let known = self.known.entry(folder.clone()).or_default();
        let ring = places.first().map(|(place, _)| Arc::clone(place.ring()));
        let lines = Lines::open(places, &folder, known, now).await?;
        let Some(ring) = ring else {
            return Ok(lines.end());
        };
        let gathering = Gathering::new(source, (of, through), (lines, folder), ring);
        let ended = gathering.gather().await?.end();
        known.extend(ended.held.iter().cloned());
        Ok(ended)
    }
}
