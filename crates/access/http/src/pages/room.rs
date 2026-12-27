//! Which pages stay where there is room for some of them only: in memory
//! ([`Shelf`](super::shelf::Shelf)) and on disk
//! ([`Folder`](super::folder::Folder)).
//!
//! Room is made from the app that takes most of it, so none loses a page to
//! another while it takes less than an even part. One that nobody asked for
//! anything for long gives way first: it would hold its part for nothing.
//!
//! Of one app, it is made as S3-FIFO does (Yang et al., SOSP 2023). Most
//! pages of a large site are asked for once in a long while, and a crawler
//! asks for each of them once. So a page starts in a small queue, and joins
//! the main one only if it is asked for again before it comes to the end of
//! that, or soon after. It pushes out no page of the main queue until then.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use tokio::time::Instant;

use super::address::Name;

/// The part of what an app takes, one in so many, that its small queue may
/// take when others need it.
const SMALL: usize = 10;

/// How many uses of a page are counted: it goes round the main queue once
/// for each.
const USES: u8 = 3;

/// What is kept of each page, a `V`, as far as there is room.
#[derive(Debug)]
pub(crate) struct Room<V> {
    /// The most bytes all of it takes.
    most: usize,
    /// How long nobody asks for a page of an app that gives way first.
    idle: Duration,
    apps: HashMap<u128, Part<V>>,
}

/// What is kept of the pages of one app.
#[derive(Debug)]
struct Part<V> {
    pages: HashMap<u128, Place<V>>,
    /// How many were put in a queue.
    puts: u64,
    small: Queue,
    main: Queue,
    left: Left,
    /// When one of them was asked for last.
    asked: Instant,
}

/// Where a page stands.
#[derive(Debug)]
struct Place<V> {
    kept: V,
    size: usize,
    stage: Stage,
    /// Its number in the queue of its stage.
    number: u64,
    /// How often it was used since it was put there, up to [`USES`].
    uses: u8,
}

/// Which queue a page is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Small,
    Main,
}

/// Pages in the order they were put in.
#[derive(Debug, Default)]
struct Queue {
    pages: BTreeMap<u64, u128>,
    /// The bytes of all of them.
    size: usize,
}

/// The pages that left the small queue last: one that is asked for again
/// belongs in the main queue.
#[derive(Debug, Default)]
struct Left {
    /// How many were noted.
    notes: u64,
    /// The pages, by when each was noted, and the other way round.
    order: BTreeMap<u64, u128>,
    numbers: HashMap<u128, u64>,
}

impl<V> Room<V> {
    /// Nothing yet, and `most` bytes at most, which apps that nobody asked
    /// anything for `idle` make room in first.
    pub(super) fn new(most: usize, idle: Duration) -> Self {
        Self {
            most,
            idle,
            apps: HashMap::new(),
        }
    }

    /// What is kept of the page `name`, now used once more.
    pub(super) fn find(&mut self, name: &Name) -> Option<&V> {
        self.apps.get_mut(&name.app())?.find(name.page())
    }

    /// What is kept of the page `name`, which is not used by this.
    pub(super) fn peek(&self, name: &Name) -> Option<&V> {
        self.apps.get(&name.app())?.peek(name.page())
    }

    /// Keeps `kept`, which takes `size` bytes, of the page `name`. If
    /// something was kept of it, this takes its place.
    pub(super) fn put(&mut self, name: &Name, kept: V, size: usize) {
        let part = self.apps.entry(name.app()).or_insert_with(Part::new);
        part.put(name.page(), kept, size);
    }

    /// Keeps nothing of the page `name` any more.
    pub(super) fn take(&mut self, name: &Name) {
        if let Some(part) = self.apps.get_mut(&name.app()) {
            let _place = part.take(name.page());
            self.drop_empty(name.app());
        }
    }

    /// Takes away what there is no room for: the names of the pages.
    pub(super) fn shrink(&mut self) -> Vec<Name> {
        let mut gone = Vec::new();
        // Each time takes one of them.
        let pages = self.apps.values().map(Part::len).sum();
        for _ in 0..pages {
            if self.size() <= self.most {
                break;
            }
            gone.extend(self.shrink_once());
        }
        gone
    }

    /// Takes one page away, if there is one: its name.
    fn shrink_once(&mut self) -> Option<Name> {
        let app = self.yields()?;
        let page = self.apps.get_mut(&app)?.shrink()?;
        self.drop_empty(app);
        Some(Name::new(app, page))
    }

    /// The bytes that all of it takes.
    pub(super) fn size(&self) -> usize {
        let sizes = self.apps.values().map(Part::size);
        sizes.fold(0, usize::saturating_add)
    }

    /// The app that makes room: the one asked for longest ago if that is
    /// long, or else the one that takes most.
    fn yields(&self) -> Option<u128> {
        let first = self
            .apps
            .iter()
            .max_by_key(|(_, part)| (part.quiet(self.idle), part.size()));
        first.map(|(app, _)| *app)
    }

    fn drop_empty(&mut self, app: u128) {
        if self.apps.get(&app).is_some_and(Part::is_empty) {
            let _part = self.apps.remove(&app);
        }
    }
}

impl<V> Part<V> {
    fn new() -> Self {
        Self {
            pages: HashMap::new(),
            puts: 0,
            small: Queue::default(),
            main: Queue::default(),
            left: Left::default(),
            asked: Instant::now(),
        }
    }

    fn len(&self) -> usize {
        self.pages.len()
    }

    fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// How long nobody asked for one of them, if that is `long` at least.
    fn quiet(&self, long: Duration) -> Option<Duration> {
        let quiet = self.asked.elapsed();
        (quiet >= long).then_some(quiet)
    }

    /// What is kept of `page`, now used once more.
    fn find(&mut self, page: u128) -> Option<&V> {
        let place = self.pages.get_mut(&page)?;
        self.asked = Instant::now();
        place.uses = place.uses.saturating_add(1).min(USES);
        Some(&place.kept)
    }

    fn peek(&self, page: u128) -> Option<&V> {
        Some(&self.pages.get(&page)?.kept)
    }

    const fn size(&self) -> usize {
        self.small.size.saturating_add(self.main.size)
    }

    const fn queue(&mut self, stage: Stage) -> &mut Queue {
        match stage {
            Stage::Small => &mut self.small,
            Stage::Main => &mut self.main,
        }
    }

    fn put(&mut self, page: u128, kept: V, size: usize) {
        self.asked = Instant::now();
        if let Some(place) = self.pages.get_mut(&page) {
            place.kept = kept;
            let before = std::mem::replace(&mut place.size, size);
            let stage = place.stage;
            self.queue(stage).weigh(before, size);
            return;
        }
        let stage = if self.left.recalls(page) {
            Stage::Main
        } else {
            Stage::Small
        };
        let place = Place {
            kept,
            size,
            stage,
            number: 0,
            uses: 0,
        };
        self.enter(page, place);
    }

    /// Puts `place` last in the queue of its stage.
    fn enter(&mut self, page: u128, mut place: Place<V>) {
        self.puts = self.puts.saturating_add(1);
        place.number = self.puts;
        self.queue(place.stage)
            .enter(place.number, page, place.size);
        let _none = self.pages.insert(page, place);
    }

    fn take(&mut self, page: u128) -> Option<Place<V>> {
        let place = self.pages.remove(&page)?;
        self.queue(place.stage).leave(place.number, place.size);
        Some(place)
    }

    /// Takes one page away, if there is one: which.
    fn shrink(&mut self) -> Option<u128> {
        loop {
            let small = self.size().checked_div(SMALL).unwrap_or_default();
            let first = if self.small.size > small {
                self.small.first()
            } else {
                self.main.first()
            };
            let page = first.or_else(|| self.small.first())?;
            let place = self.take(page)?;
            let Some(place) = self.passed(page, place) else {
                return Some(page);
            };
            self.enter(page, place);
        }
    }

    /// The `place` of `page`, the first of its queue, as it goes on in the
    /// main one if it was used; or `None`, and it goes out.
    fn passed(&mut self, page: u128, place: Place<V>) -> Option<Place<V>> {
        let uses = match (place.stage, place.uses.checked_sub(1)) {
            (Stage::Main, Some(uses)) => uses,
            (Stage::Small, Some(_)) => 0,
            (Stage::Main, None) => return None,
            (Stage::Small, None) => {
                self.left.note(page, self.main.pages.len());
                return None;
            }
        };
        Some(Place {
            kept: place.kept,
            size: place.size,
            stage: Stage::Main,
            number: place.number,
            uses,
        })
    }
}

impl Queue {
    fn first(&self) -> Option<u128> {
        self.pages.values().next().copied()
    }

    fn enter(&mut self, number: u64, page: u128, size: usize) {
        self.size = self.size.saturating_add(size);
        let _none = self.pages.insert(number, page);
    }

    fn leave(&mut self, number: u64, size: usize) {
        self.size = self.size.saturating_sub(size);
        let _page = self.pages.remove(&number);
    }

    /// One of them takes `size` bytes, and not `before` as it did.
    const fn weigh(&mut self, before: usize, size: usize) {
        self.size = self.size.saturating_sub(before).saturating_add(size);
    }
}

impl Left {
    /// Notes that `page` left, and forgets all but the last `most`, and this
    /// one.
    fn note(&mut self, page: u128, most: usize) {
        let _before = self.recalls(page);
        self.notes = self.notes.saturating_add(1);
        let _first = self.order.insert(self.notes, page);
        let _number = self.numbers.insert(page, self.notes);
        while self.order.len() > most.max(1) {
            if let Some((_, oldest)) = self.order.pop_first() {
                let _forgotten = self.numbers.remove(&oldest);
            }
        }
    }

    /// Whether `page` left lately. It is then forgotten: it is back.
    fn recalls(&mut self, page: u128) -> bool {
        let number = self.numbers.remove(&page);
        number.is_some_and(|number| self.order.remove(&number).is_some())
    }
}
