//! Which numbers the vertices that a query adds get.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeId;
use oleaph_gql::Changes;
use oleaph_graph::{Ends, Failure, Finding, Found, GlobalVertexId, Place, Refusal, Vgp};
use oleaph_shard::NamespaceId;
use oleaph_storage::group::Slot;
use oleaph_storage::{Abort, Settling};

use crate::direct::placing::place;
use crate::shards::{Error, Shards};

/// About how many bytes a vertex takes, with the edges that led to its
/// place.
const VERTEX: u64 = 128;

/// The numbers that new vertices get, by what they went by before.
pub(super) type Numbers = BTreeMap<GlobalVertexId, GlobalVertexId>;

/// The number of `vertex` in the graph, which is in `numbers` if it is new.
pub(super) fn numbered(vertex: GlobalVertexId, numbers: &Numbers) -> GlobalVertexId {
    numbers.get(&vertex).copied().unwrap_or(vertex)
}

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

/// The vertices that a query adds, each with those that its new edges lead
/// to or from, or that the query held when there are none.
#[derive(Debug)]
pub(super) struct Newcomers {
    /// In the order they are numbered in.
    vertices: Vec<GlobalVertexId>,
    /// Of each of them.
    neighbors: BTreeMap<GlobalVertexId, Vec<GlobalVertexId>>,
}

impl Newcomers {
    /// Those of `changes`.
    pub(super) fn of(changes: &Changes) -> Self {
        let vertices = changes.added.iter().map(|added| added.vertex);
        let linked = changes.linked.iter().map(|linked| linked.ends);
        let mut among = Self::among(vertices.collect(), linked);
        for added in &changes.added {
            among.or_near(added.vertex, &added.near);
        }
        among
    }

    /// Has the new `vertex` go near `others` if none of its edges says better.
    fn or_near(&mut self, vertex: GlobalVertexId, others: &[GlobalVertexId]) {
        if let Some(near) = self.neighbors.get_mut(&vertex)
            && near.is_empty()
        {
            near.extend_from_slice(others);
        }
    }

    /// `vertices`, some of which edges `linked` lead to or from.
    fn among(vertices: Vec<GlobalVertexId>, linked: impl Iterator<Item = Ends>) -> Self {
        let mut neighbors: BTreeMap<_, _> = vertices
            .iter()
            .map(|vertex| (*vertex, Vec::new()))
            .collect();
        let both = linked.flat_map(|ends| [(ends.from(), ends.to()), (ends.to(), ends.from())]);
        for (vertex, other) in both.filter(|(vertex, other)| vertex != other) {
            if let Some(near) = neighbors.get_mut(&vertex) {
                near.push(other);
            }
        }
        Self {
            vertices,
            neighbors,
        }
    }

    /// The number of each, near those of its neighbors that have one, after
    /// those that are `placed` already; or else the partitions that it takes
    /// to know besides. `drawn` says where those without neighbors go.
    pub(super) fn place(
        &self,
        (shards, namespace): (&impl Shards, NamespaceId),
        (drawn, settling): (Slot, Settling),
        placed: &Placed,
    ) -> Result<Result<Placed, BTreeSet<Vgp>>, Error> {
        let Placed {
            mut rooms,
            mut numbers,
        } = placed.clone();
        let mut unknown = BTreeSet::new();
        for vertex in &self.vertices {
            if numbers.contains_key(vertex) {
                continue;
            }
            let near: Vec<_> = self.near(*vertex, &numbers).collect();
            let (_, place) = place(shards, namespace, &near, drawn)?;
            let place = settled(place, settling);
            let bytes = |vgp| rooms.0.get(&vgp).map(|room| room.bytes).ok_or(vgp);
            if let Ok(vgp) = place.choose(bytes) {
                let _none = numbers.insert(*vertex, rooms.take(vgp)?);
            } else {
                unknown.extend(place.vgps().filter(|vgp| !rooms.0.contains_key(vgp)));
            }
        }
        Ok(if unknown.is_empty() {
            Ok(Placed { rooms, numbers })
        } else {
            Err(unknown)
        })
    }

    /// The neighbors of `vertex` that have a number, new ones as `numbers`
    /// has it.
    fn near(
        &self,
        vertex: GlobalVertexId,
        numbers: &Numbers,
    ) -> impl Iterator<Item = GlobalVertexId> {
        let near = self.neighbors.get(&vertex).into_iter().flatten();
        near.filter_map(|other| {
            if self.neighbors.contains_key(other) {
                numbers.get(other).copied()
            } else {
                Some(*other)
            }
        })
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
    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_graph::{Ends, Failure, Found, GlobalVertexId, Refusal, Vgp};
    use oleaph_storage::Abort;

    use super::{Newcomers, Numbers, Placed, Rooms, VERTEX};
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

    #[test]
    fn a_vertex_goes_near_the_others_that_have_a_number() {
        let vertex = |vgp, number| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(number));
        let [one, two] = [0, 1].map(|number| vertex(u16::MAX, number));
        let old = vertex(3, 7);
        let links = [(one, two), (one, one), (old, two), (two, old)];
        let links = links.map(|(from, to)| Ends::new(from, EdgeLabel::new(2), to));
        let newcomers = Newcomers::among(vec![one, two], links.into_iter());
        let near = |new, numbers: &Numbers| newcomers.near(new, numbers).collect::<Vec<_>>();
        let nothing = Numbers::new();
        assert_eq!(near(one, &nothing), [], "nor is it near itself");
        assert_eq!(near(two, &nothing), [old, old]);
        let numbered = vertex(5, 9);
        let numbers = Numbers::from([(one, numbered)]);
        assert_eq!(near(one, &numbers), []);
        assert_eq!(near(two, &numbers), [numbered, old, old]);
    }
    #[test]
    fn a_vertex_without_edges_goes_near_what_the_query_held() {
        let vertex = |vgp, number| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(number));
        let [one, two] = [0, 1].map(|number| vertex(u16::MAX, number));
        let [old, held] = [3, 4].map(|vgp| vertex(vgp, 7));
        let mut near = Newcomers::among(vec![one, two], [].into_iter());
        let _new = near.neighbors.insert(two, vec![old]);
        near.or_near(two, &[held]);
        near.or_near(one, &[held]);
        near.or_near(old, &[held]);
        let near = |new| near.near(new, &Numbers::new()).collect::<Vec<_>>();
        assert_eq!([one, two, old].map(near), [vec![held], vec![old], vec![]]);
    }
}
