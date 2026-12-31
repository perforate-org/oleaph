//! `CLIENT TRACKING`: a client keeps copies of what it read, and is told
//! once when the value of a key may be another.
//!
//! A key is minded before it is read, so no change is missed between the
//! two, and one watch of it does for every connection that read it. What a
//! connection hears comes after the reply to what it asked before: a copy
//! that is wrong already is dropped right after it was made.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Weak};

use futures_util::future::join_all;
use oleaph_doors::listening::{Inbox, Listeners};
use oleaph_live::Hears;
use parking_lot::Mutex;
use tokio::sync::OnceCell;

use super::EACH;
use super::hub::Said;
use crate::command::{Caching, Tracked};
use crate::keyspace::{Keyspace, Minding};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// The most keys a server minds for its clients: past them, it tells those
/// who read one of the others, and forgets it.
const MOST: usize = 1 << 18;

/// A database, and a key in it.
type Place = (u32, Arc<[u8]>);

/// Which keys the clients of a server keep copies of.
#[derive(Debug, Default)]
pub(super) struct Tracking(Arc<Mutex<Table>>);

#[derive(Debug, Default)]
struct Table {
    spots: HashMap<Place, Arc<Spot>>,
    readers: Listeners<Place, Said>,
    /// Where each connection reads.
    places: HashMap<u64, Places>,
}

/// Where a connection reads.
#[derive(Debug, Default)]
struct Places {
    each: HashSet<Place>,
    /// About how many bytes they hold.
    weight: usize,
}

impl Places {
    fn add(&mut self, place: Place) {
        let weight = weight(&place);
        if self.each.insert(place) {
            self.weight = self.weight.saturating_add(weight);
        }
    }

    fn remove(&mut self, place: &Place) {
        if self.each.remove(place) {
            self.weight = self.weight.saturating_sub(weight(place));
        }
    }
}

/// About how many bytes a server holds for a connection that reads `place`.
fn weight(place: &Place) -> usize {
    place.1.len().saturating_add(EACH)
}

/// Tells who hears on `inbox` that what it is about to read of `names` may
/// be another by the time it has it: nobody minds them.
pub(super) fn untold(inbox: &Inbox<Said>, names: Vec<Vec<u8>>) {
    let mut one = Listeners::default();
    one.listen((), 0, inbox);
    for name in names {
        let _told = one.hand(&(), &Said::Stale(Arc::from(name)));
    }
}

/// A key that some connections read.
struct Spot {
    place: Place,
    table: Weak<Mutex<Table>>,
    /// What minds it, once that is known: nothing, when nobody can.
    minding: OnceCell<Option<Minding>>,
}

impl fmt::Debug for Spot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spot")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

impl Hears for Spot {
    fn changed(&self) {
        let Some(table) = self.table.upgrade() else {
            return;
        };
        let mut table = table.lock();
        let is_newest = |spot: &Arc<Self>| std::ptr::eq(Arc::as_ptr(spot), self);
        if table.spots.get(&self.place).is_some_and(is_newest) {
            let spot = table.tell(&self.place);
            drop(table);
            drop(spot);
        }
    }
}

impl Table {
    /// Tells those who read `place` that it may be another, and forgets it.
    fn tell(&mut self, place: &Place) -> Option<Arc<Spot>> {
        let said = Said::Stale(Arc::clone(&place.1));
        for id in self.readers.close(place, &said) {
            if let Some(places) = self.places.get_mut(&id) {
                places.remove(place);
            }
        }
        self.spots.remove(place)
    }

    /// Connection `id`, which hears on `inbox`, reads `place` from now on.
    fn read(
        &mut self,
        (id, inbox): (u64, &Inbox<Said>),
        place: Place,
        made: impl FnOnce(Place) -> Spot,
    ) -> Arc<Spot> {
        let spot = if let Some(spot) = self.spots.get(&place) {
            Arc::clone(spot)
        } else {
            if self.spots.len() >= MOST
                && let Some(other) = self.spots.keys().next().cloned()
            {
                let _spot = self.tell(&other);
            }
            let spot = Arc::new(made(place.clone()));
            let _none = self.spots.insert(place.clone(), Arc::clone(&spot));
            spot
        };
        self.readers.listen(place.clone(), id, inbox);
        self.places.entry(id).or_default().add(place);
        spot
    }
}

impl Tracking {
    /// Connection `id`, which hears on `inbox`, is about to read `names` in
    /// `database`, whose keys `keyspace` has: once this is done, it hears of
    /// any change that it may not see.
    pub(super) async fn read(
        &self,
        reader: (u64, &Inbox<Said>),
        (database, keyspace): (u32, &impl Keyspace),
        names: impl IntoIterator<Item = Vec<u8>>,
    ) {
        let made = |place| Spot {
            place,
            table: Arc::downgrade(&self.0),
            minding: OnceCell::new(),
        };
        let spots: Vec<_> = {
            let mut table = self.0.lock();
            let places = names.into_iter().map(|name| (database, Arc::from(name)));
            places
                .map(|place| table.read(reader, place, made))
                .collect()
        };
        let minded = spots.into_iter().map(|spot| async move {
            let hears: Arc<dyn Hears> = Arc::<Spot>::clone(&spot);
            let mind = || keyspace.mind(&spot.place.1, Arc::downgrade(&hears));
            if spot.minding.get_or_init(mind).await.is_none() {
                spot.changed();
            }
        });
        let _all = join_all(minded).await;
    }

    /// About how many bytes it holds for connection `id`.
    pub(super) fn weight(&self, id: u64) -> usize {
        self.0
            .lock()
            .places
            .get(&id)
            .map_or(0, |places| places.weight)
    }

    /// Connection `id` keeps no copies any more.
    pub(super) fn forget(&self, id: u64) {
        let mut table = self.0.lock();
        let mut unread = Vec::new();
        let places = table.places.remove(&id).unwrap_or_default();
        for place in places.each {
            table.readers.leave(&place, id);
            if table.readers.listening(&place) == 0 {
                unread.extend(table.spots.remove(&place));
            }
        }
        drop(table);
        drop(unread);
    }
}

/// Whether a connection hears of changes of what it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Tracks {
    #[default]
    Off,
    /// Of what `Tracked` says, but for what the next command reads when
    /// `CLIENT CACHING` was asked before it.
    On(Tracked, Next),
}

/// Whether `CLIENT CACHING` was asked for the next command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    AsAll,
    Otherwise,
}

impl Tracks {
    /// Whether what the next command reads is tracked.
    const fn has_next(self) -> bool {
        matches!(
            self,
            Self::On(Tracked::Every, _)
                | Self::On(Tracked::Chosen, Next::Otherwise)
                | Self::On(Tracked::Others, Next::AsAll)
        )
    }

    /// The names of what the next command reads, `names`, as far as the
    /// client keeps them.
    pub(super) fn copied<N: IntoIterator<Item = Vec<u8>>>(
        self,
        names: impl FnOnce() -> N,
    ) -> Vec<Vec<u8>> {
        if self.has_next() {
            names().into_iter().collect()
        } else {
            Vec::new()
        }
    }

    /// The same, once the next command ran.
    pub(super) const fn after(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::On(tracked, _) => Self::On(tracked, Next::AsAll),
        }
    }

    /// The same, once `CLIENT TRACKING ON` asked for `tracked`.
    pub(super) fn on(self, tracked: Tracked) -> Result<Self, Refusal> {
        match self {
            Self::On(before, _) if before != tracked => Err(Refusal::TracksOtherwise),
            Self::On(..) | Self::Off => Ok(Self::On(tracked, Next::AsAll)),
        }
    }

    /// The same, once `CLIENT CACHING` said `caching`.
    pub(super) const fn caching(self, caching: Caching) -> Result<Self, Refusal> {
        match (self, caching) {
            (Self::On(tracked @ Tracked::Chosen, _), Caching::Yes)
            | (Self::On(tracked @ Tracked::Others, _), Caching::No) => {
                Ok(Self::On(tracked, Next::Otherwise))
            }
            (Self::On(Tracked::Others, _), Caching::Yes) => Err(Refusal::CachesYes),
            (Self::On(Tracked::Chosen, _), Caching::No) => Err(Refusal::CachesNo),
            (Self::Off | Self::On(Tracked::Every, _), _) => Err(Refusal::CachesNothing),
        }
    }

    /// What `CLIENT GETREDIR` answers: nobody else hears of it.
    pub(super) const fn redirected(self) -> Reply {
        Reply::Integer(match self {
            Self::Off => -1,
            Self::On(..) => 0,
        })
    }

    /// What `CLIENT TRACKINGINFO` answers.
    pub(super) fn info(self) -> Reply {
        let (on, tracked, caching) = match self {
            Self::Off => ("off", None, None),
            Self::On(tracked, next) => {
                let (tracked, caching) = match tracked {
                    Tracked::Every => (None, None),
                    Tracked::Chosen => (Some("optin"), Some("caching-yes")),
                    Tracked::Others => (Some("optout"), Some("caching-no")),
                };
                ("on", tracked, caching.filter(|_| next == Next::Otherwise))
            }
        };
        let flags = [Some(on), tracked, caching].into_iter().flatten();
        Reply::Map(vec![
            (
                Reply::text("flags"),
                Reply::Array(flags.map(Reply::text).collect()),
            ),
            (Reply::text("redirect"), self.redirected()),
            (Reply::text("prefixes"), Reply::Array(Vec::new())),
        ])
    }
}
