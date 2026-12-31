//! Copies of what keys hold, dropped once that may be another.

use std::fmt;
use std::io;
use std::sync::{Arc, OnceLock, Weak};

use oleaph_client::{Direct, Error, Mind, Shards};
use oleaph_meta::Assurance;
use oleaph_shard::SpaceId;
use oleaph_storage::{End, Span};
use parking_lot::Mutex;
use tokio::sync::OnceCell;

use self::room::Room;
use super::{Minded, Tidings};
use crate::ear::Hears;

mod room;

/// What a key holds, or nothing.
pub type Value = Option<Arc<[u8]>>;

/// A key of a space.
type Place = (SpaceId, Arc<[u8]>);

/// The spots that have room, each by its key.
type Table = Arc<Mutex<Room<Place, Arc<Spot>>>>;

/// Copies of what keys hold, those worth most where not all have room.
///
/// A key is minded before it is read, or by the leader that reads it at once,
/// and its copy goes as soon as it may be wrong: `specs/live/mind.qnt`, where
/// the node and its client are one. So a copy is wrong for no longer than a word
/// of the change takes. While none comes, as from a shard that is out of reach,
/// copies are good for twenty seconds.
#[derive(Debug)]
pub struct Copies<S> {
    shards: S,
    tidings: Tidings<S>,
    table: Table,
}

/// Where the copy of what a key holds goes, for all who ask for it at once.
struct Spot {
    place: Place,
    table: Weak<Mutex<Room<Place, Arc<Self>>>>,
    read: OnceCell<Result<Value, Error>>,
    /// What minds the key, once it was read: without that it is no copy to
    /// keep.
    minded: OnceLock<Minded>,
}

impl fmt::Debug for Spot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spot")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

impl Spot {
    /// Lets the next who asks read the key anew.
    fn leave(&self) {
        let Some(table) = self.table.upgrade() else {
            return;
        };
        let is_this = |spot: &Arc<Self>| std::ptr::eq(Arc::as_ptr(spot), self);
        let left = table.lock().remove_if(&self.place, is_this);
        // What minds it goes once nothing is locked.
        drop(left);
    }
}

impl Hears for Spot {
    fn changed(&self) {
        self.leave();
    }
}

impl<S: Shards + Clone> Copies<S> {
    /// None yet of what `shards` hold, for which there is room for about `most`
    /// bytes.
    ///
    /// # Errors
    ///
    /// As [`Tidings::new`].
    pub fn new(shards: S, most: usize) -> io::Result<Self> {
        Ok(Self {
            tidings: Tidings::new(shards.clone())?,
            shards,
            table: Arc::new(Mutex::new(Room::of(most))),
        })
    }

    /// Hears what changes, for as long as it is polled: a copy is good for
    /// twenty seconds without it.
    pub async fn listen(&self) {
        self.tidings.listen().await;
    }

    /// The copy of what `key` of `space` holds, if there is one that is good.
    #[must_use]
    pub fn copy(&self, space: SpaceId, key: &[u8]) -> Option<Value> {
        let place = (space, Arc::from(key));
        let spot = Arc::clone(self.table.lock().used(&place)?);
        let Ok(value) = spot.read.get()? else {
            return None;
        };
        if spot
            .minded
            .get()
            .is_some_and(|minded| minded.stands(self.shards.now()))
        {
            return Some(value.clone());
        }
        spot.leave();
        None
    }

    /// What `key` of `space` holds: the copy, or else what is there, of which a
    /// copy is kept then. Those who ask while it is read share the answer.
    ///
    /// # Errors
    ///
    /// As [`Direct::get`].
    pub async fn get(&self, space: SpaceId, key: &[u8]) -> Result<Value, Error> {
        if let Some(value) = self.copy(space, key) {
            return Ok(value);
        }
        let spot = self.spot((space, Arc::from(key)));
        spot.read.get_or_init(|| self.read(&spot)).await.clone()
    }

    /// Drops the copies of `keys` of `space`, which whoever has them wrote: they
    /// are to read what they wrote.
    pub fn forget<K: AsRef<[u8]>>(&self, space: SpaceId, keys: impl IntoIterator<Item = K>) {
        for key in keys {
            let place = (space, Arc::from(key.as_ref()));
            let left = self.table.lock().remove_if(&place, |_| true);
            drop(left);
        }
    }

    fn spot(&self, place: Place) -> Arc<Spot> {
        let mut table = self.table.lock();
        if let Some(spot) = table.used(&place) {
            return Arc::clone(spot);
        }
        let spot = Arc::new(Spot {
            place: place.clone(),
            table: Arc::downgrade(&self.table),
            read: OnceCell::new(),
            minded: OnceLock::new(),
        });
        let weight = place.1.len();
        let left = table.put(place, Arc::clone(&spot), weight);
        drop(table);
        drop(left);
        spot
    }

    /// What the key of `spot` holds, which stays there if that is minded.
    async fn read(&self, spot: &Arc<Spot>) -> Result<Value, Error> {
        let (space, key) = &spot.place;
        let hears: Arc<dyn Hears> = Arc::<Spot>::clone(spot);
        let hears = Arc::downgrade(&hears);
        let newest = async || {
            let held = Direct::new(&self.shards).get(*space, key).await;
            held.map(|value| value.map(Arc::from))
        };
        let (value, minded) = if self.shards.assurance(*space) == Some(Assurance::Cft) {
            match self.tidings.value((*space, key), hears).await {
                Some((minded, value)) => (Ok(value.map(Arc::from)), Some(minded)),
                None => (newest().await, None),
            }
        } else {
            // Members may be behind what this client saw. What is read once
            // they mind it is not.
            let minded = match only(key) {
                Some(mind) => self.tidings.mind(*space, mind, hears).await,
                None => None,
            };
            (newest().await, minded)
        };
        match (&value, minded) {
            (Ok(held), Some(minded)) => {
                let _first = spot.minded.set(minded);
                let weight = key
                    .len()
                    .saturating_add(held.as_deref().map_or(0, <[u8]>::len));
                let is_this = |other: &Arc<Spot>| Arc::ptr_eq(other, spot);
                let left = self.table.lock().weigh(&spot.place, weight, is_this);
                drop(left);
            }
            _ => spot.leave(),
        }
        value
    }
}

/// That somebody minds `key` alone.
fn only(key: &[u8]) -> Option<Mind> {
    let past = [key, &[0]].concat();
    let span = Span::new(key, End::Before(past))?;
    Some(Mind::new(span, vec![key.to_vec()]))
}
