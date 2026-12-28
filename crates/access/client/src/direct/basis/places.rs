//! Which numbers the vertices that a query adds get.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeId;
use oleaph_gql::{Newcomers, Numbers};
use oleaph_graph::{Failure, Finding, Found, GlobalVertexId, Numbered, Place, Refusal, Vgp};
use oleaph_shard::SpaceId;
use oleaph_storage::group::Slot;
use oleaph_storage::{Abort, Settling};

use super::placing::place;
use crate::shards::{Error, Shards};

/// About how many bytes a vertex takes, with the edges that led to its
/// place.
const VERTEX: u64 = 128;

/// The numbers of new vertices, and what is left of the partitions that they
/// are in.
#[derive(Debug, Clone, Default)]
pub(super) struct Placed {
    rooms: Rooms,
    numbers: Numbers,
}

impl Placed {
    /// What is known of the partitions, to note more of it.
    pub(super) const fn rooms(&mut self) -> &mut Rooms {
        &mut self.rooms
    }

    /// It, unless a number is left out before one of `added`, all that are to
    /// be added, in its partition, which gives them in order.
    ///
    /// # Errors
    ///
    /// When one is.
    pub(super) fn unbroken(
        self,
        added: impl Iterator<Item = GlobalVertexId>,
    ) -> Result<Self, Error> {
        let added: BTreeSet<_> = added
            .filter_map(|vertex| self.numbers.get(&vertex).copied())
            .collect();
        let mut left_out = self
            .numbers
            .values()
            .filter(|number| !added.contains(number));
        let is_broken = left_out.any(|number| {
            let mut later = added.range(*number..);
            later.next().is_some_and(|next| next.vgp() == number.vgp())
        });
        if is_broken {
            let why = "a vertex whose id was told is gone again before another";
            return Err(Error::Failed(why.to_owned()));
        }
        Ok(self)
    }

    /// It with the number of each of `newcomers` besides, near those of its
    /// neighbors that have one; or else the partitions that it takes to know
    /// for that. `drawn` says where those without neighbors go.
    pub(super) fn with(
        &self,
        newcomers: &Newcomers,
        (shards, space): (&impl Shards, SpaceId),
        (drawn, settling): (Slot, Settling),
    ) -> Result<Result<Self, BTreeSet<Vgp>>, Error> {
        let Self {
            mut rooms,
            mut numbers,
        } = self.clone();
        let mut unknown = BTreeSet::new();
        for vertex in newcomers.vertices() {
            if numbers.contains_key(&vertex) {
                continue;
            }
            let near: Vec<_> = newcomers.near(vertex, &numbers).collect();
            let (_, place) = place(shards, space, &near, (drawn, Numbered::Ahead))?;
            let place = settled(place, settling);
            let bytes = |vgp| rooms.0.get(&vgp).map(|room| room.bytes).ok_or(vgp);
            if let Ok(vgp) = place.choose(bytes) {
                let _none = numbers.insert(vertex, rooms.take(vgp)?);
            } else {
                unknown.extend(place.vgps().filter(|vgp| !rooms.0.contains_key(vgp)));
            }
        }
        Ok(if unknown.is_empty() {
            Ok(Self { rooms, numbers })
        } else {
            Err(unknown)
        })
    }

    /// The numbers.
    pub(super) const fn numbers(&self) -> &Numbers {
        &self.numbers
    }
}

/// What there is of some partitions.
#[derive(Debug, Clone, Default)]
pub(super) struct Rooms(BTreeMap<Vgp, Room>);

/// What there is of a partition.
#[derive(Debug, Clone, Copy)]
struct Room {
    /// The number the next vertex gets.
    next: u32,
    /// The bytes it takes.
    bytes: u64,
}

impl Rooms {
    /// Notes what a read of the room of `vgp` found.
    pub(super) fn note(&mut self, vgp: Vgp, finding: &Finding) -> Result<(), Error> {
        let (next, bytes) = match finding {
            Ok(Found::Room { next, bytes }) => (*next, *bytes),
            // The shard opens the partition for its first vertex.
            Err(Refusal::Unheld(_)) => (0, 0),
            Ok(_) => return Err(Error::Failed("no room of a partition".to_owned())),
            Err(refusal) => return Err(Error::Refused(Abort::Graph(*refusal))),
        };
        let _before = self.0.insert(vgp, Room { next, bytes });
        Ok(())
    }

    /// The number of another vertex in `vgp`, whose room is noted.
    fn take(&mut self, vgp: Vgp) -> Result<GlobalVertexId, Error> {
        let full = Refusal::Failed {
            vgp,
            failure: Failure::Full,
        };
        let full = || Error::Refused(Abort::Graph(full));
        let room = self.0.get_mut(&vgp).ok_or_else(full)?;
        let number = room.next;
        room.next = number.checked_add(1).ok_or_else(full)?;
        room.bytes = room.bytes.saturating_add(VERTEX);
        Ok(GlobalVertexId::new(vgp, NodeId::new(number)))
    }
}

/// `place` as `settling` has it.
fn settled(place: Place, settling: Settling) -> Place {
    match settling {
        Settling::Beside => place,
        Settling::Around => place.around(),
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{Failure, Found, GlobalVertexId, Refusal, Vgp};
    use oleaph_storage::Abort;

    use super::{Placed, Rooms, VERTEX};
    use crate::shards::Error;

    #[test]
    fn a_partition_numbers_vertices_until_it_is_full() {
        let vgp = Vgp::new(3);
        let mut rooms = Rooms::default();
        let (next, bytes) = (u32::MAX - 1, 7);
        rooms.note(vgp, &Ok(Found::Room { next, bytes })).unwrap();
        let first = GlobalVertexId::new(vgp, NodeId::new(next));
        assert_eq!(rooms.take(vgp), Ok(first));
        assert_eq!(rooms.0.get(&vgp).map(|room| room.bytes), Some(7 + VERTEX));
        let failure = Failure::Full;
        let full = Err(Error::Refused(Abort::Graph(Refusal::Failed {
            vgp,
            failure,
        })));
        assert_eq!(rooms.take(vgp), full);
        assert!(rooms.take(Vgp::new(4)).is_err(), "nothing is known of it");
    }

    #[test]
    fn a_partition_leaves_out_no_number_but_the_last() {
        let vertex = |vgp, number| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(number));
        let new = [0, 1, 2].map(|nth| vertex(u16::MAX, nth));
        let ids = [vertex(3, 7), vertex(3, 8), vertex(4, 0)];
        let placed = Placed {
            numbers: new.into_iter().zip(ids).collect(),
            ..Placed::default()
        };
        let [one, two, three] = new;
        assert!(placed.clone().unbroken(new.into_iter()).is_ok());
        assert!(placed.clone().unbroken([one, three].into_iter()).is_ok());
        assert!(placed.clone().unbroken(std::iter::once(one)).is_ok());
        assert!(placed.unbroken([two, three].into_iter()).is_err());
    }

    #[test]
    fn a_partition_that_is_not_there_has_nothing() {
        let vgp = Vgp::new(3);
        let mut rooms = Rooms::default();
        rooms.note(vgp, &Err(Refusal::Unheld(vgp))).unwrap();
        let first = GlobalVertexId::new(vgp, NodeId::new(0));
        assert_eq!(rooms.take(vgp), Ok(first));
        for other in [Ok(Found::Degree(1)), Err(Refusal::Absent)] {
            assert!(rooms.note(vgp, &other).is_err(), "{other:?}");
        }
    }
}
