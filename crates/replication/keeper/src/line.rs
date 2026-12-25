//! The copies of one bucket under way, one at each place.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use futures_util::future::join_all;
use oleaph_client::ChunkName;
use oleaph_objects::{ObjectKey, PlaceName};

use crate::audit::{Drawn, Finding, Mended, Sheet};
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
pub(crate) const ROUND: Duration = Duration::from_secs(7_200);

/// How long after it looked it looks again before it puts more, to leave time
/// for the longest file to arrive.
const FRESH: Duration = Duration::from_secs(3_600);

/// How long a mark holds off those who put files: whoever put it stops
/// removing before.
const LIMIT: Duration = Duration::from_secs(86_400);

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
    /// The files that were read back, and are not as they were put.
    bad: Vec<Sheet>,
    found: Vec<Finding>,
}

impl Line {
    /// The copy in `folder` of `place`, of which what was `drawn` is read
    /// back: what it holds is not known before it is [mended](Self::mend).
    fn open(place: Place, folder: String, drawn: Option<&Drawn>) -> Result<Self, Trouble> {
        // Before the first of the places is asked: what is gone by then is
        // not seen.
        let looked = Instant::now();
        unmarked(&place, &folder)?;
        place.ring().leave_copies(place.vault())?;
        let mut shelf = Shelf::list(place, folder)?;
        let bad = drawn.map(|drawn| shelf.audit(drawn)).transpose()?;
        Ok(Self {
            shelf,
            looked,
            head: None,
            bad: bad.unwrap_or_default(),
            found: Vec::new(),
        })
    }

    /// Puts the bundles that were found damaged again, as one of `donors` has
    /// them, and reads what the copy holds, some of which was `known` before.
    fn mend(&mut self, donors: &[Shelf], known: Option<&Arc<Head>>) -> Result<(), Trouble> {
        for sheet in std::mem::take(&mut self.bad) {
            let whole = match sheet {
                Sheet::Bundle(name) => donated(donors, &name).map(|bytes| (name, bytes)),
                // Each place has pages of its own.
                Sheet::Page(_) => None,
            };
            let mended = match whole {
                Some((name, bytes)) => {
                    self.put_bundle(name, &bytes)?;
                    Mended::Again
                }
                None => Mended::Anew,
            };
            self.found.push(Finding {
                place: self.at().clone(),
                file: format!("{}/{sheet}", sheet.kind().within(&self.shelf.folder)),
                mended,
            });
        }
        self.head = Head::find(&self.shelf, known, None)?;
        Ok(())
    }

    /// Which place it is at.
    const fn at(&self) -> &PlaceName {
        self.shelf.place.name()
    }

    /// Looks whether files may still be put `now`.
    fn stand(&mut self, now: Instant) -> Result<(), Trouble> {
        match Standing::after(now.saturating_duration_since(self.looked)) {
            Standing::Holds => Ok(()),
            Standing::Asks => {
                unmarked(&self.shelf.place, &self.shelf.folder)?;
                self.looked = now;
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
        self.stand(Instant::now())?;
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
        self.stand(Instant::now())?;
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
            let file = donated(donors, &bundle);
            let file = file.ok_or_else(|| Trouble::Gone(bundle.to_string()))?;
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

/// The bundle `name`, as the first of `donors` that has it whole does.
fn donated(donors: &[Shelf], name: &FileName) -> Option<Vec<u8>> {
    let mut having = donors.iter().filter(|donor| donor.bundles.contains(name));
    having.find_map(|donor| donor.file(name).ok().flatten())
}

/// Fails when someone marked the copy in `folder` of `place`, to remove files
/// there.
fn unmarked(place: &Place, folder: &str) -> Result<(), Trouble> {
    let now = SystemTime::now();
    let marks = place.vault().dated(&Kind::Mark.within(folder))?;
    if marks.into_iter().any(|(_, put)| holds_off(put, now)) {
        return Err(Trouble::Marked);
    }
    Ok(())
}

/// Whether a mark `put` then holds off those who put files `now`.
fn holds_off(put: SystemTime, now: SystemTime) -> bool {
    // One of a clock that runs ahead was put a moment ago.
    now.duration_since(put).map_or(true, |age| age < LIMIT)
}

/// The copies of a bucket once it was read.
#[derive(Debug)]
pub(crate) struct Ended {
    /// What each holds.
    pub held: Vec<(PlaceName, Arc<Head>)>,
    /// Those that failed.
    pub failed: Vec<(PlaceName, Trouble)>,
    /// What the places lost or damaged.
    pub found: Vec<Finding>,
}

/// The copies of a bucket under way, and those that failed.
#[derive(Debug, Default)]
pub(crate) struct Lines {
    going: Vec<Line>,
    failed: Vec<(PlaceName, Trouble)>,
    found: Vec<Finding>,
}

impl Lines {
    /// The copies in `folder` of each of `places`, some of which were `known`
    /// before. What is given with a place is read back of the copy there.
    pub(crate) async fn open(
        places: Vec<(Place, Option<Drawn>)>,
        folder: &str,
        known: &BTreeMap<PlaceName, Arc<Head>>,
    ) -> io::Result<Self> {
        let opening = places.into_iter().map(|(place, drawn)| {
            let folder = folder.to_owned();
            aside(move || {
                let name = place.name().clone();
                Line::open(place, folder, drawn.as_ref()).map_err(|trouble| (name, trouble))
            })
        });
        let mut lines = Self::default();
        for opened in join_all(opening).await {
            match opened? {
                Ok(line) => lines.going.push(line),
                Err(failed) => lines.failed.push(failed),
            }
        }
        let (donors, known) = (Line::shelves(&lines.going), known.clone());
        lines
            .each(move |line| line.mend(&donors, known.get(line.at())))
            .await?;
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
        let Self {
            going,
            mut failed,
            mut found,
        } = self;
        let mut held = Vec::new();
        for line in going {
            let place = line.at().clone();
            found.extend(line.found);
            match line.head {
                Some(last) => held.push((place, last)),
                None => failed.push((place, Trouble::NoCopy)),
            }
        }
        Ended {
            held,
            failed,
            found,
        }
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
                (line, Err(trouble)) => {
                    self.fail(line.at().clone(), trouble);
                    self.found.extend(line.found);
                }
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
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_vault::{Directory, Vault as _};

    use super::{FRESH, LIMIT, Line, ROUND, Standing, holds_off};
    use crate::place::Place;
    use crate::trouble::Trouble;

    fn before(age: Duration) -> Duration {
        age.saturating_sub(Duration::from_nanos(1))
    }

    #[test]
    fn what_was_seen_holds_for_a_while() {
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

    #[test]
    fn a_mark_holds_off_for_a_day() {
        let put = SystemTime::UNIX_EPOCH + LIMIT;
        for (now, holds) in [
            (SystemTime::UNIX_EPOCH, true),
            (put, true),
            (put + before(LIMIT), true),
            (put + LIMIT, false),
        ] {
            assert_eq!(holds_off(put, now), holds, "{now:?}");
        }
    }

    #[test]
    fn who_took_long_looks_again() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Directory::new(dir.path().to_owned());
        let ring = Arc::new("01".repeat(32).parse().unwrap());
        let place = Place::new("here".parse().unwrap(), Arc::new(vault.clone()), ring);
        let mut line = Line::open(place, "bucket/copy".to_owned(), None).unwrap();
        let opened = line.looked;
        line.stand(opened + before(FRESH)).unwrap();
        assert_eq!(line.looked, opened, "there was no need");
        line.stand(opened + FRESH).unwrap();
        assert_eq!(line.looked, opened + FRESH);
        let marked = opened + (FRESH + FRESH);
        vault.put("bucket/copy/mark", "00", &[]).unwrap();
        let refused = line.stand(marked);
        assert!(matches!(refused, Err(Trouble::Marked)), "{refused:?}");
        let late = line.stand(opened + (FRESH + ROUND));
        assert!(matches!(late, Err(Trouble::Slow)), "{late:?}");
    }
}
