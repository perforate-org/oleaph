//! That a change of the committee completes though one of its members lies
//! and another is always far behind the rest.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::committee::{Change, Endorsement};
use crate::dag::{Depth, Given, Lane, Laned};

/// How many ticks a message takes from or to the member that is far away,
/// and between any others.
const FAR: u64 = 30;
const NEAR: u64 = 1;

/// The member that is far away, and its seat.
const AWAY: u64 = 4;

/// Members that never rest, whose floors lie less deep than the way to the
/// one that is far away and back is long.
fn hasty(config: Config) -> Config {
    config.restless().reaching(Depth::new(16))
}

/// The endorsement of `change` by `node`, as an order.
fn endorsed(node: u64, change: &Change) -> Vec<u8> {
    let config = Config::new(NodeId::new(node), key(node), vouchers());
    let endorsement: Endorsement = config.sign(|domain| change.signed(domain)).unwrap();
    Order::Endorse(change.clone(), endorsement).encode()
}

/// Has the node in `seat` give its member the order `command`, by which the
/// committee changes itself.
fn post(table: &mut Table, seat: usize, command: Vec<u8>) {
    let given = Laned::new(Lane::Committee, Given::new(command).unwrap());
    table.tell(seat, Told::Given(vec![given]));
}

/// How many ticks a message from `from` to `to` takes.
fn way(from: NodeId, to: NodeId) -> u64 {
    if from.get() == AWAY || to.get() == AWAY {
        FAR
    } else {
        NEAR
    }
}

/// Has each member wait no longer for a round it waits for.
fn expire(table: &mut Table) {
    for seat in 0..table.members.len() {
        if let Some(round) = table.timers[seat].take() {
            table.tell(seat, Told::Expired(round));
        }
    }
}

/// Has each member find that its whole beat passed.
fn beat(table: &mut Table) {
    // The first of two finds that much passed since the last.
    for seat in (0..table.members.len()).flat_map(|seat| [seat, seat]) {
        let now = table.now();
        let done = table.members[seat].beat(now).unwrap();
        table.took(seat, &done);
    }
}

/// Messages by when they arrive.
#[derive(Default)]
struct Network {
    flights: BTreeMap<(u64, u64), (NodeId, NodeId, Message)>,
    sent: u64,
}

impl Network {
    /// Runs `table` for `ticks`, or until `done`: whether it is.
    fn run(&mut self, table: &mut Table, ticks: u64, done: impl Fn(&Table) -> bool) -> bool {
        let start = self.flights.keys().next().map_or(0, |(at, _)| *at);
        for tick in start..start.saturating_add(ticks) {
            for (from, to, message) in std::mem::take(&mut table.flights) {
                let at = tick.saturating_add(way(from, to));
                self.sent = self.sent.saturating_add(1);
                let _new = self.flights.insert((at, self.sent), (from, to, message));
            }
            let later = self.flights.split_off(&(tick.saturating_add(1), 0));
            for (from, to, message) in std::mem::replace(&mut self.flights, later).into_values() {
                table.hand(from, to, message);
            }
            if tick % 4 == 0 {
                expire(table);
            }
            if tick % (2 * FAR) == 0 {
                beat(table);
            }
            if done(table) {
                return true;
            }
        }
        false
    }
}

/// The rounds of the own blocks that the member in `seat` holds and that carry
/// `command`.
fn carried(table: &Table, seat: usize, command: &[u8]) -> BTreeSet<u64> {
    let member = &table.members[seat];
    let own = member.core.held().filter(|block| {
        let mut commands = block.batch().commands();
        block.header().author() == member.config.node()
            && commands.any(|carried| carried.as_bytes() == command)
    });
    own.map(|block| block.header().round().get()).collect()
}

fn gone_on(table: &Table) -> bool {
    table.succeeded[1..]
        .iter()
        .all(|epoch| *epoch == Some(Epoch::new(1)))
}

//= docs/bft.md#replacing-members-automatically
//# It completes even if up to `f` members stop or lie, as long as the
//# others can reach each other in time.
#[test]
fn a_change_that_a_member_far_away_must_consent_to_completes() {
    let mut table = Table::shaped(unwritten, hasty);
    let mut network = Network::default();
    let change = change_to(1, &[1, 2, 3, 4]).change().clone();
    let _never: bool = network.run(&mut table, 200, |_| false);
    // The first says nothing of the change, but makes its blocks.
    for node in 2..=4 {
        let seat = usize::try_from(node).unwrap() - 1;
        post(&mut table, seat, endorsed(node, &change));
    }
    let done = network.run(&mut table, 2_000, gone_on);
    let rounds: Vec<_> = table
        .members
        .iter()
        .map(|m| (m.core.round(), m.height()))
        .collect();
    assert!(done, "{rounds:?}");
}

#[test]
fn a_member_offers_what_its_node_gave_it_again_before_any_floor_passes_that() {
    let mut table = Table::shaped(unwritten, hasty);
    let mut network = Network::default();
    let change = change_to(1, &[1, 2, 3, 4]).change().clone();
    let _never: bool = network.run(&mut table, 200, |_| false);
    let command = endorsed(AWAY, &change);
    let seat = usize::try_from(AWAY).unwrap() - 1;
    post(&mut table, seat, command.clone());
    // No longer than its blocks are on their way: nobody else knows of it.
    let _nor_now: bool = network.run(&mut table, FAR - 2, |_| false);
    let rounds = Vec::from_iter(carried(&table, seat, &command));
    assert!(rounds.len() > 2, "{rounds:?}");
    let apart = rounds.windows(2).map(|two| two[1] - two[0]);
    assert!(apart.skip(1).all(|apart| apart == 4), "{rounds:?}");
}
