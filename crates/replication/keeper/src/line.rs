//! The copies of one bucket under way, one at each place.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use futures_util::future::join_all;
use oleaph_client::ChunkName;
use oleaph_objects::{ObjectKey, PlaceName};

use crate::bundle::listed;
use crate::head::Head;
use crate::name::{FileName, PageName, hex};
use crate::page::{Object, Placement};
use crate::place::{Kind, Place, Shelf, aside};
use crate::sealed::Writing;
use crate::state::State;
use crate::trouble::Trouble;

/// How long after it looked at a place a keeper puts files there: whoever
/// removes files waits as long after it marked the place, and sees them.
pub(crate) const ROUND: Duration = Duration::from_secs(2 * 60 * 60);

/// How long after it looked it looks again before it puts more, to leave time
/// for the longest file to arrive.
const FRESH: Duration = Duration::from_secs(60 * 60);

/// How long a mark holds off those who put files: whoever put it stops
/// removing before.
const LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether what a keeper saw at a place still holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// It does.
    Holds,
    /// It does if no one marked the place since.
    Asks,
    /// It may not.
    Over,
}

impl Standing {
    /// That of what was seen `age` ago.
    fn after(age: Duration) -> Self {
        if age < FRESH {
            Self::Holds
        } else if age < ROUND {
            Self::Asks
        } else {
            Self::Over
        }
    }
}

/// The copy of a bucket at one place.
#[derive(Debug)]
struct Line {
    shelf: Shelf,
    /// When it looked at the place last.
    looked: Instant,
    /// What the copy holds, if there is one.
    head: Option<Arc<Head>>,
}

impl Line {
    /// The copy in `folder` of `place`, some of which was `known` before.
    fn open(place: Place, folder: String, known: Option<&Arc<Head>>) -> Result<Self, Trouble> {
        // Before the first of the places is asked: what is gone by then is
        // not seen.
        let looked = Instant::now();
        unmarked(&place, &folder)?;
        place.ring().leave_copies(place.vault())?;
        let shelf = Shelf::list(place, folder)?;
        let head = Head::find(&shelf, known, None)?;
        Ok(Self {
            shelf,
            looked,
            head,
        })
    }

    /// Which place it is at.
    const fn at(&self) -> &PlaceName {
        self.shelf.place.name()
    }

    /// Looks whether files may still be put.
    fn stand(&mut self) -> Result<(), Trouble> {
        match Standing::after(self.looked.elapsed()) {
            Standing::Holds => Ok(()),
            Standing::Asks => {
                let looked = Instant::now();
                unmarked(&self.shelf.place, &self.shelf.folder)?;
                self.looked = looked;
                Ok(())
            }
            Standing::Over => Err(Trouble::Slow),
        }
    }

    /// Puts `bytes`, the bundle `name`, unless it is there.
    fn put_bundle(&mut self, name: FileName, bytes: &[u8]) -> Result<(), Trouble> {
        if self.shelf.bundles.contains(&name) {
            return Ok(());
        }
        self.stand()?;
        let folder = Kind::Bundle.within(&self.shelf.folder);
        self.shelf.place.put(&folder, &name.to_string(), bytes)?;
        self.shelf.bundles.extend([name]);
        Ok(())
    }

    /// Puts the page that has the copy hold `state`, unless it does already
    /// and says so of late.
    fn put_page(&mut self, state: State) -> Result<(), Trouble> {
        let Some(page) = Head::next(self.head.as_deref(), state) else {
            return Ok(());
        };
        self.stand()?;
        let folder = Kind::Page.within(&self.shelf.folder);
        let mut writing = Writing::new(&folder)?;
        writing.push(self.shelf.place.ring(), &page.encode()?)?;
        let file = writing.finish(self.shelf.place.ring(), &[])?;
        let name = PageName::new(page.through, file.name);
        self.shelf
            .place
            .put(&folder, &name.to_string(), &file.bytes)?;
        self.shelf.pages.extend([name]);
        let before = self.head.take().map(Arc::unwrap_or_clone);
        self.head = Some(Arc::new(Head::after(before, name, page)));
        Ok(())
    }

    /// Has the copy hold `state`, whose chunks lie at one of `donors` at least.
    fn hold(&mut self, mut state: State, donors: &[Shelf]) -> Result<(), Trouble> {
        let chunks = state.objects.values().flat_map(|object| object.chunks());
        let placed = chunks.map(|chunk| {
            let there = || state.placed.get(&chunk).copied();
            let placed = self.placed(&chunk).or_else(there);
            let gone = || Trouble::Gone(hex(chunk.as_bytes()));
            Ok((chunk, placed.ok_or_else(gone)?))
        });
        state.placed = placed.collect::<Result<_, Trouble>>()?;
        let needed: BTreeSet<_> = state.placed.values().map(|at| at.bundle).collect();
        let lacked: Vec<_> = needed.difference(&self.shelf.bundles).copied().collect();
        for bundle in lacked {
            let file = donors
                .iter()
                .filter(|donor| donor.bundles.contains(&bundle))
                .find_map(|donor| donor.file(&bundle).ok().flatten())
                .ok_or_else(|| Trouble::Gone(bundle.to_string()))?;
            self.put_bundle(bundle, &file)?;
        }
        self.put_page(state)
    }

    /// What each of `lines` has at its place.
    fn shelves(lines: &[Self]) -> Vec<Shelf> {
        lines.iter().map(|line| line.shelf.clone()).collect()
    }

    /// The object at `key`, if the copy holds one.
    fn object(&self, key: &ObjectKey) -> Option<&Arc<Object>> {
        self.head.as_ref()?.object(key)
    }

    /// Where the chunks lie at this place, as its pages say.
    fn chunks(&self) -> impl Iterator<Item = (ChunkName, Placement)> {
        let named = self.head.iter().flat_map(|head| head.chunks());
        named.filter(|(_, placed)| self.shelf.bundles.contains(&placed.bundle))
    }

    /// Where the chunk `name` lies at this place, as its pages say.
    fn placed(&self, name: &ChunkName) -> Option<Placement> {
        let placed = self.head.as_ref()?.placed(name);
        placed.filter(|placed| self.shelf.bundles.contains(&placed.bundle))
    }

    /// Where the chunks of the bundles that no page names lie: those of a
    /// copy that stopped before its page.
    fn orphans(&self) -> io::Result<Vec<(ChunkName, Placement)>> {
        let named: BTreeSet<FileName> = self
            .head
            .iter()
            .flat_map(|head| head.chunks())
            .map(|(_, placed)| placed.bundle)
            .collect();
        let mut placed = Vec::new();
        for name in self.shelf.bundles.difference(&named) {
            match self.shelf.bundle(name, |reading| listed(name, reading)) {
                Ok(found) => placed.extend(found.into_iter().flatten()),
                // It is as good as gone.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
                Err(error) => return Err(error),
            }
        }
        Ok(placed)
    }
}

/// Fails when someone marked the copy in `folder` of `place`, to remove files
/// there.
fn unmarked(place: &Place, folder: &str) -> Result<(), Trouble> {
    let now = SystemTime::now();
    let marks = place.vault().dated(&Kind::Mark.within(folder))?;
    let holds = |put: SystemTime| now.duration_since(put).map_or(true, |age| age < LIMIT);
    if marks.into_iter().any(|(_, put)| holds(put)) {
        return Err(Trouble::Marked);
    }
    Ok(())
}

/// The copies of a bucket once it was read.
#[derive(Debug)]
pub(crate) struct Ended {
    /// What each holds.
    pub held: Vec<(PlaceName, Arc<Head>)>,
    /// Those that failed.
    pub failed: Vec<(PlaceName, Trouble)>,
}

/// The copies of a bucket under way, and those that failed.
#[derive(Debug, Default)]
pub(crate) struct Lines {
    going: Vec<Line>,
    failed: Vec<(PlaceName, Trouble)>,
}

impl Lines {
    /// The copies in `folder` of each of `places`, some of which were `known`
    /// before.
    pub(crate) async fn open(
        places: Vec<Place>,
        folder: &str,
        known: &BTreeMap<PlaceName, Arc<Head>>,
    ) -> io::Result<Self> {
        let opening = places.into_iter().map(|place| {
            let known = known.get(place.name()).cloned();
            let folder = folder.to_owned();
            aside(move || {
                let name = place.name().clone();
                Line::open(place, folder, known.as_ref()).map_err(|trouble| (name, trouble))
            })
        });
        let mut lines = Self::default();
        for opened in join_all(opening).await {
            match opened? {
                Ok(line) => lines.going.push(line),
                Err(failed) => lines.failed.push(failed),
            }
        }
        Ok(lines)
    }

    /// Whether none is under way.
    pub(crate) const fn is_over(&self) -> bool {
        self.going.is_empty()
    }

    /// The object at `key` as a copy holds it, if it is as `fits` says.
    pub(crate) fn object(
        &self,
        key: &ObjectKey,
        fits: impl Fn(&Object) -> bool,
    ) -> Option<Arc<Object>> {
        let mut held = self.going.iter().filter_map(|line| line.object(key));
        held.find(|object| fits(object)).cloned()
    }

    /// Where the chunks of the copies lie, at one place each at least.
    pub(crate) fn chunks(&self) -> impl Iterator<Item = (ChunkName, Placement)> {
        self.going.iter().flat_map(Line::chunks)
    }

    /// Notes that there is no copy at `place`, for `trouble`.
    pub(crate) fn fail(&mut self, place: PlaceName, trouble: Trouble) {
        self.failed.push((place, trouble));
    }

    /// What the copies under way hold, and those that failed.
    pub(crate) fn end(self) -> Ended {
        let Self { going, mut failed } = self;
        let mut held = Vec::new();
        for line in going {
            let place = line.at().clone();
            match line.head {
                Some(last) => held.push((place, last)),
                None => failed.push((place, Trouble::NoCopy)),
            }
        }
        Ended { held, failed }
    }

    /// Does `work` on each at once. Those it fails on are under way no more.
    async fn each(
        &mut self,
        work: impl Fn(&mut Line) -> Result<(), Trouble> + Send + Sync + 'static,
    ) -> io::Result<()> {
        let work = Arc::new(work);
        let working = std::mem::take(&mut self.going).into_iter().map(|mut line| {
            let work = Arc::clone(&work);
            aside(move || {
                let done = work(&mut line);
                (line, done)
            })
        });
        for worked in join_all(working).await {
            match worked? {
                (line, Ok(())) => self.going.push(line),
                (line, Err(trouble)) => self.fail(line.at().clone(), trouble),
            }
        }
        Ok(())
    }

    /// Puts `bytes`, the bundle `name`, at each.
    pub(crate) async fn ship(&mut self, name: FileName, bytes: Vec<u8>) -> io::Result<()> {
        self.each(move |line| line.put_bundle(name, &bytes)).await
    }

    /// Where the chunks of the bundles that no page names lie.
    pub(crate) async fn orphans(&mut self) -> io::Result<Vec<(ChunkName, Placement)>> {
        let (found, finding) = std::sync::mpsc::channel();
        self.each(move |line| {
            // Whoever asks waits for all of them.
            let _heard = found.send(line.orphans()?);
            Ok(())
        })
        .await?;
        Ok(finding.try_iter().flatten().collect())
    }

    /// Has each hold `held`, whose chunks lie at one place under way at least.
    pub(crate) async fn hold(&mut self, held: State) -> io::Result<()> {
        let donors = Line::shelves(&self.going);
        self.each(move |line| line.hold(held.clone(), &donors))
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{FRESH, ROUND, Standing};

    #[test]
    fn what_was_seen_holds_for_a_while() {
        let before = |age: Duration| age.saturating_sub(Duration::from_nanos(1));
        for (age, standing) in [
            (Duration::ZERO, Standing::Holds),
            (before(FRESH), Standing::Holds),
            (FRESH, Standing::Asks),
            (before(ROUND), Standing::Asks),
            (ROUND, Standing::Over),
        ] {
            assert_eq!(Standing::after(age), standing, "{age:?}");
        }
    }
}
