//! How many clients may be in at once, and whose places they take.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};
use std::num::NonZeroUsize;
use std::sync::Arc;

use parking_lot::Mutex;

/// The share of a room that those from one network may take: one place in so
/// many.
const EACH: usize = 8;
/// How many places that is, at least and at most, however large the room is.
const EACH_WITHIN: (usize, usize) = (32, 1024);
/// The share of a room that is kept for those who come by one door, one place
/// in so many, and how many places that is at most.
const KEPT: usize = 32;
/// See [`KEPT`].
const KEPT_MOST: usize = 64;

/// Where a client comes from, as far as its address tells: an address of the
/// fourth version of the internet protocol, or the network of one of the
/// sixth, all of whose addresses are usually one party's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Network(Ipv6Addr);

impl Network {
    /// That of `address`.
    #[must_use]
    pub fn of(address: IpAddr) -> Self {
        /// The bits that name a network.
        const NAMING: u128 = u128::MAX << 64;
        match address.to_canonical() {
            IpAddr::V4(address) => Self(address.to_ipv6_mapped()),
            IpAddr::V6(address) => Self((address.to_bits() & NAMING).into()),
        }
    }
}

/// How many clients may be in at once, whichever door they came by.
#[derive(Debug, Clone)]
pub struct Room(Arc<Mutex<Places>>);

/// Which places of a room are left.
#[derive(Debug)]
struct Places {
    /// How many those from one network may take.
    each: usize,
    /// How many each door keeps for those who come by it.
    kept: usize,
    /// How many are left to whoever comes first.
    open: usize,
    /// How many are left of those that each door keeps, by its number.
    doors: BTreeMap<u64, usize>,
    /// How many those from each network took, if any.
    networks: BTreeMap<Network, usize>,
    /// How many doors there ever were.
    ever: u64,
}

impl Room {
    /// Room for `most` clients.
    #[must_use]
    pub fn of(most: usize) -> Self {
        let share = |of: usize| most.checked_div(of).unwrap_or(0);
        let (least, limit) = EACH_WITHIN;
        Self(Arc::new(Mutex::new(Places {
            each: share(EACH).clamp(least, limit),
            kept: share(KEPT).min(KEPT_MOST),
            open: most,
            doors: BTreeMap::new(),
            networks: BTreeMap::new(),
            ever: 0,
        })))
    }

    /// Lets `most` clients from one network be in at once.
    pub fn allow_each(&self, most: NonZeroUsize) {
        self.0.lock().each = most.get();
    }

    /// What is kept for those who come by one more door.
    pub(crate) fn ward(&self) -> Ward {
        let mut places = self.0.lock();
        let kept = places.kept.min(places.open);
        places.open = places.open.saturating_sub(kept);
        places.ever = places.ever.wrapping_add(1);
        let door = places.ever;
        let _none = places.doors.insert(door, kept);
        drop(places);
        Ward {
            room: self.clone(),
            door,
        }
    }
}

/// The places of a [`Room`] that a door has to give: what is open to all, and
/// what is kept for its own. Those go back to all when it is dropped.
#[derive(Debug)]
pub(crate) struct Ward {
    room: Room,
    door: u64,
}

impl Ward {
    /// A place for a client from `address`, unless none is left, or none to
    /// those from its network. Those from this machine have no network: what
    /// something here passes on may come from anywhere.
    pub(crate) fn place(&self, address: IpAddr) -> Option<Place> {
        let is_local = address.to_canonical().is_loopback();
        let network = (!is_local).then(|| Network::of(address));
        let mut places = self.room.0.lock();
        let taken = network.and_then(|network| places.networks.get(&network).copied());
        let taken = taken.unwrap_or(0);
        if taken >= places.each {
            return None;
        }
        let of = places.take(self.door)?;
        if let Some(network) = network {
            let _before = places.networks.insert(network, taken.saturating_add(1));
        }
        drop(places);
        Some(Place {
            room: self.room.clone(),
            of,
            network,
        })
    }
}

impl Drop for Ward {
    fn drop(&mut self) {
        let mut places = self.room.0.lock();
        let left = places.doors.remove(&self.door).unwrap_or(0);
        places.open = places.open.saturating_add(left);
    }
}

/// Whose a place is that a client took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    /// Whoever's comes first.
    All,
    /// This door's.
    Door(u64),
}

impl Places {
    /// A place for one who came by `door`: of its own only once none is open
    /// to all.
    fn take(&mut self, door: u64) -> Option<Of> {
        if let Some(open) = self.open.checked_sub(1) {
            self.open = open;
            return Some(Of::All);
        }
        let kept = self.doors.get_mut(&door)?;
        *kept = kept.checked_sub(1)?;
        Some(Of::Door(door))
    }

    /// Takes back a place `of` a door or of all.
    fn give_back(&mut self, of: Of) {
        let door = match of {
            Of::All => None,
            Of::Door(door) => self.doors.get_mut(&door),
        };
        // That of a door that is closed is anyone's.
        let left = door.unwrap_or(&mut self.open);
        *left = left.saturating_add(1);
    }
}

/// A client's place in a [`Room`], which it leaves when dropped.
#[derive(Debug)]
pub(crate) struct Place {
    room: Room,
    of: Of,
    network: Option<Network>,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut places = self.room.0.lock();
        places.give_back(self.of);
        let Some(network) = self.network else {
            return;
        };
        let taken = places.networks.remove(&network);
        if let Some(left) = taken
            .and_then(|taken| taken.checked_sub(1))
            .filter(|left| *left > 0)
        {
            let _none = places.networks.insert(network, left);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::num::NonZeroUsize;

    use super::{Network, Place, Room, Ward};

    /// The `last` address of a network of the fourth version.
    fn from(last: u8) -> IpAddr {
        [192, 0, 2, last].into()
    }

    /// The places that `ward` gives to those from `address`, at most `most`.
    fn places(ward: &Ward, address: IpAddr, most: usize) -> Vec<Place> {
        (0..most).map_while(|_| ward.place(address)).collect()
    }

    //= docs/protection.md#connections
    //# An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of
    //# those connections: 32 at least and 1,024 at most.
    #[test]
    fn those_of_one_network_are_from_one_place() {
        let network = |address: &str| Network::of(address.parse().unwrap());
        assert_eq!(network("192.0.2.1"), network("::ffff:192.0.2.1"), "mapped");
        assert_ne!(network("192.0.2.1"), network("192.0.2.2"));
        assert_eq!(network("2001:db8:0:1::1"), network("2001:db8:0:1:f::2"));
        assert_ne!(network("2001:db8:0:1::1"), network("2001:db8:0:2::1"));
    }

    //= docs/protection.md#connections
    //# An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of
    //# those connections: 32 at least and 1,024 at most.
    #[test]
    fn those_from_one_network_leave_places_to_others() {
        let room = Room::of(768);
        let (front, back) = (room.ward(), room.ward());
        let mut crowd = places(&front, from(1), 1000);
        assert_eq!(crowd.len(), 96, "an eighth");
        assert!(back.place(from(1)).is_none(), "by any door");
        assert!(front.place(from(2)).is_some(), "but others may");
        drop(crowd.pop());
        let next = back.place(from(1));
        assert!(next.is_some(), "once one left");
        assert!(back.place(from(1)).is_none(), "the others are still there");
        drop(next);
        drop(crowd);
        assert!(room.0.lock().networks.is_empty(), "all are forgotten");

        room.allow_each(NonZeroUsize::new(3).unwrap());
        assert_eq!(places(&front, from(1), 1000).len(), 3, "as is said");
    }

    #[test]
    fn how_many_one_network_may_take_of_this_process_can_be_said() {
        crate::allow_each(NonZeroUsize::new(3).unwrap());
        assert_eq!(places(&crate::HERE.ward(), from(1), 1000).len(), 3);
    }

    //= docs/protection.md#connections
    //# An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of
    //# those connections: 32 at least and 1,024 at most.
    #[test]
    fn how_many_one_network_may_take_is_bounded_both_ways() {
        for (most, each) in [(40, 32), (1 << 20, 1024), (usize::MAX, 1024)] {
            let ward = Room::of(most).ward();
            assert_eq!(places(&ward, from(1), 2000).len(), each, "of {most}");
        }
    }

    //= docs/protection.md#connections
    //# **A proxy on the same machine has no such limit,** nor has any other
    //# connection from there.
    #[test]
    fn those_from_this_machine_may_come_from_anywhere() {
        let ward = Room::of(768).ward();
        for local in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
            let all = places(&ward, local.parse().unwrap(), 1000);
            assert_eq!(all.len(), 768, "{local}");
        }
    }

    //= docs/protection.md#connections
    //# **Every port keeps some connections for its own clients**, 64 at most
    #[test]
    fn a_crowd_at_one_door_leaves_places_at_another() {
        let room = Room::of(320);
        let (front, back) = (room.ward(), room.ward());
        let crowd: Vec<_> = (0..=255)
            .flat_map(|last| places(&front, from(last), 2))
            .collect();
        assert_eq!(crowd.len(), 310, "all but the ten the other keeps");
        assert!(front.place(from(0)).is_none());
        let kept = places(&back, from(0), 1000);
        assert_eq!(kept.len(), 10, "which are its own");
        drop(kept);
        assert_eq!(places(&back, from(0), 1000).len(), 10, "again");

        drop(back);
        let late = places(&front, from(0), 1000);
        assert_eq!(late.len(), 10, "all are open once it is closed");
        drop((late, crowd));
        assert_eq!(room.0.lock().open, 310, "all but what the first keeps");
        drop(front);
        assert_eq!(room.0.lock().open, 320);
    }

    //= docs/protection.md#connections
    //# **Every port keeps some connections for its own clients**, 64 at most
    #[test]
    fn a_large_room_keeps_no_more_than_enough_for_a_door() {
        let room = Room::of(1 << 20);
        let _ward = room.ward();
        assert_eq!(room.0.lock().open, (1 << 20) - 64);
    }

    #[test]
    fn a_place_outlives_its_door() {
        let room = Room::of(64);
        let ward = room.ward();
        let here = "127.0.0.1".parse().unwrap();
        let all = places(&ward, here, 1000);
        assert_eq!(all.len(), 64);
        drop(ward);
        drop(all);
        assert_eq!(room.0.lock().open, 64, "and is given back");
    }
}
