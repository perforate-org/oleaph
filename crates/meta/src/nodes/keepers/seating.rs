//! Who sits where: a layout that uses the keepers' room as far as it goes,
//! keeps the pieces of a chunk apart, and moves as few as it can.
//!
//! It goes as Garage's does (Auvray, Quinson, *An algorithm for geo-
//! distributed and redundant storage in Garage*, 2023). First, how much a
//! group may hold at most, and with it how many seats each keeper takes,
//! which needs no search here, as all groups are alike. Then a flow from the
//! groups to the keepers, through the places, whose cost is the seats that
//! move.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_pieces::Code;

use super::Keeper;
use super::flow::{Network, Way};
use super::layout::{Group, Layout};
use crate::nodes::place::Place;

/// How finely room is counted: this many units a GiB.
const UNITS: u64 = 1 << 20;

/// How the pieces of a chunk are kept apart: no more in one of these than
/// the code can spare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Apart {
    /// Regions.
    Regions,
    /// Data centers.
    Datacenters,
    /// Nodes alone.
    Nodes,
}

/// What fails at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Zone<'a> {
    Region(&'a str),
    Datacenter(&'a Place),
    Node(NodeId),
}

impl Apart {
    /// What `keeper` fails with.
    fn zone(self, keeper: &Keeper) -> Zone<'_> {
        match (self, keeper.place()) {
            (Self::Regions, Some(place)) => Zone::Region(place.region().as_str()),
            (Self::Datacenters, Some(place)) => Zone::Datacenter(place),
            (Self::Nodes, Some(_)) | (_, None) => Zone::Node(keeper.node()),
        }
    }
}

/// The keepers to seat, by what fails at once.
type Zones<'a> = BTreeMap<Zone<'a>, Vec<&'a Keeper>>;

/// A layout of `code` on `keepers`, none of them `silent` if the others are
/// enough, that moves the fewest pieces from `before`: `None` when there are
/// too few keepers.
pub(super) fn seat(
    code: Code,
    keepers: &[Keeper],
    silent: &BTreeSet<NodeId>,
    before: Option<&Layout>,
) -> Option<Layout> {
    let awake: Vec<&Keeper> = keepers
        .iter()
        .filter(|keeper| !silent.contains(&keeper.node()))
        .collect();
    let seated = if awake.len() >= usize::from(code.pieces()) {
        awake
    } else {
        keepers.iter().collect()
    };
    let (zones, caps) = [Apart::Regions, Apart::Datacenters, Apart::Nodes]
        .into_iter()
        .find_map(|apart| {
            let mut zones = Zones::new();
            for keeper in &seated {
                zones.entry(apart.zone(keeper)).or_default().push(keeper);
            }
            let caps = caps(code, &zones)?;
            Some((zones, caps))
        })?;
    let before = before.filter(|before| before.code() == code);
    let rows = fill(code, &zones, &caps, before)?;
    let nodes: Vec<NodeId> = seated.iter().map(|keeper| keeper.node()).collect();
    let rows = Group::all().zip(rows).map(|(group, row)| {
        ordered(
            &row,
            before.map(|before| before.seats(group)),
            group,
            &nodes,
        )
    });
    Layout::new(code, rows)
}

/// How many seats each keeper takes at most, for each group to hold as much
/// as it can: `None` when the keepers of `zones` cannot seat `code` at all.
fn caps(code: Code, zones: &Zones<'_>) -> Option<BTreeMap<NodeId, u32>> {
    let widest = zones.values().flatten().map(|keeper| units(keeper)).max()?;
    if !fits(code, zones, 1) {
        return None;
    }
    // The most each piece of a group may hold, in units: `fit` does, and
    // `short` does not.
    let (mut fit, mut short) = (1_u64, widest.saturating_add(1));
    // Each round halves what is between; once nothing is, it changes neither.
    for _ in 0..u64::BITS {
        let middle = fit.midpoint(short);
        if fits(code, zones, middle) {
            fit = middle;
        } else {
            short = middle;
        }
    }
    let each = zones.values().flatten();
    Some(
        each.map(|keeper| (keeper.node(), cap(keeper, fit)))
            .collect(),
    )
}

/// The room of `keeper`, in units.
fn units(keeper: &Keeper) -> u64 {
    u64::from(keeper.room().gib()).saturating_mul(UNITS)
}

/// How many seats `keeper` takes when a piece of a group holds `size`
/// units: one of each group at most.
fn cap(keeper: &Keeper, size: u64) -> u32 {
    let most = units(keeper).checked_div(size).unwrap_or(0);
    let groups = u32::try_from(Group::COUNT).unwrap_or(u32::MAX);
    u32::try_from(most).unwrap_or(u32::MAX).min(groups)
}

/// Whether `zones` seat every piece of every group when each holds `size`
/// units. As the groups are alike, it is enough to count: seats shared out
/// over all groups evenly are a flow, and where there is one, there is one
/// of whole seats.
fn fits(code: Code, zones: &Zones<'_>, size: u64) -> bool {
    let groups = u32::try_from(Group::COUNT).unwrap_or(u32::MAX);
    let most = groups.saturating_mul(zone_most(code));
    let seats = zones.values().map(|keepers| {
        let all = keepers.iter().map(|keeper| cap(keeper, size));
        all.fold(0_u32, u32::saturating_add).min(most)
    });
    seats.fold(0_u32, u32::saturating_add) >= groups.saturating_mul(u32::from(code.pieces()))
}

/// How many pieces of a chunk one zone holds at most: as many as may be
/// lost, and one of a code that spares none.
fn zone_most(code: Code) -> u32 {
    u32::from(code.spare()).max(1)
}

/// Seats every group with keepers of `zones`, each for as many as `caps`
/// says, moving the fewest from `before`: the nodes of each group.
fn fill(
    code: Code,
    zones: &Zones<'_>,
    caps: &BTreeMap<NodeId, u32>,
    before: Option<&Layout>,
) -> Option<Vec<Vec<NodeId>>> {
    let mut net = Network::default();
    let (from, to) = (net.spot(), net.spot());
    let mut spots = BTreeMap::new();
    for (node, cap) in caps {
        let spot = net.spot();
        let _seats = net.way((spot, to), *cap, 0);
        let _new = spots.insert(*node, spot);
    }
    let mut rows = Vec::with_capacity(Group::COUNT);
    for group in Group::all() {
        let row = net.spot();
        let _pieces = net.way((from, row), u32::from(code.pieces()), 0);
        let earlier = before.map(|before| before.seats(group)).unwrap_or_default();
        let mut seats: Vec<(NodeId, Way)> = Vec::with_capacity(caps.len());
        // Each group starts from another zone, so that groups share few
        // nodes where there are many, and more nodes help when one is lost.
        let shared: Vec<&Vec<&Keeper>> = zones.values().collect();
        for keepers in turned(&shared, group) {
            let zone = net.spot();
            let _apart = net.way((row, zone), zone_most(code), 0);
            for keeper in turned(keepers, group) {
                let node = keeper.node();
                let moves = u32::from(!earlier.contains(&node));
                let seat = net.way((zone, *spots.get(&node)?), 1, moves);
                seats.push((node, seat));
            }
        }
        rows.push(seats);
    }
    let _carried = net.carry(from, to);
    let seated = |seats: Vec<(NodeId, Way)>| {
        let chosen = seats.into_iter().filter(|(_, way)| net.carried(*way) > 0);
        chosen.map(|(node, _)| node).collect()
    };
    Some(rows.into_iter().map(seated).collect())
}

/// `all`, from another one on for each group.
fn turned<T>(all: &[T], group: Group) -> impl Iterator<Item = &T> {
    let turn = group.at().checked_rem(all.len()).unwrap_or(0);
    all.iter().cycle().skip(turn).take(all.len())
}

/// `row`, the nodes of `group`, in the order of their seats: each that sat
/// before keeps its seat, as its piece is that seat's, and the others take
/// the free ones, from another node of `nodes` on for each group, so that
/// each node has seats of every kind.
fn ordered(
    row: &[NodeId],
    before: Option<&[NodeId]>,
    group: Group,
    nodes: &[NodeId],
) -> Vec<NodeId> {
    let sat = before.unwrap_or_default();
    let mut new = turned(nodes, group).filter(|node| row.contains(node) && !sat.contains(node));
    (0..row.len())
        .filter_map(|seat| {
            let stays = sat.get(seat).filter(|node| row.contains(node));
            stays.or_else(|| new.next()).copied()
        })
        .collect()
}
