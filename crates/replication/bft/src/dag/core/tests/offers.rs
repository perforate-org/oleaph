//! What a member offers until a height holds it.

use super::*;
use crate::committee::{NextKey, Tenure};
use crate::dag::Post;
use crate::fixture::key_in;
use crate::order::Order;

/// Member `node`'s key for the epoch after, as a member offers it.
fn post(node: u64) -> Post {
    let next = (Tenure::Next, &key_in(node, 1));
    let next = NextKey::sign(
        &key(node),
        DOMAIN,
        (NodeId::new(node), oleaph_levels::Release::OURS),
        next,
    );
    Post::of(&Order::Next(next)).unwrap()
}

/// A member whose floors lie 16 rounds deep: it offers what it has to every
/// four.
fn offering(node: u64) -> Config {
    config(node).reaching(Depth::new(16))
}

/// The rounds of the blocks of the member in `seat` that carry `command`.
fn carried(network: &Network, seat: usize, command: &[u8]) -> Vec<u64> {
    let seat = &network.seats[seat];
    let own = seat.kept.iter();
    let own = own.filter(|block| {
        let mut commands = block.batch().commands();
        commands.any(|carried| carried.as_bytes() == command)
    });
    let rounds: BTreeSet<u64> = own.map(|block| block.header().round().get()).collect();
    rounds.into_iter().collect()
}

#[test]
fn a_member_offers_what_it_has_to_until_it_is_told_a_height_holds_it() {
    let mut network = Network::of(CALM, &[], |node| resting(node).reaching(Depth::new(16)));
    let offer = post(2);
    network.act(0, Event::Posts(vec![offer.clone()]));
    assert!(!network.rest_within(2_000), "it goes on");
    network.act(0, Event::Posts(Vec::new()));
    network.rest();
    let rounds = carried(&network, 0, &offer.bytes());
    assert!(rounds.len() > 2, "{rounds:?}");
    assert_eq!(
        rounds[0], 4,
        "a quarter of the way to a floor from the first"
    );
    let apart = rounds.windows(2).map(|two| two[1] - two[0]);
    assert!(
        apart.eq(std::iter::repeat_n(4, rounds.len() - 1)),
        "{rounds:?}"
    );
    let last = network.seats[0].core.round().get();
    assert!(
        rounds[rounds.len() - 1] + 4 <= last,
        "none after: {rounds:?}, {last}"
    );
}

#[test]
fn what_a_member_offers_goes_once_each_time_though_its_blocks_sink() {
    let mut network = Network::of(CALM, &[], offering);
    // Its blocks reach none of the others: all of them sink.
    network.seats[3].hears = Vec::new();
    let offer = post(4);
    network.act(3, Event::Posts(vec![offer.clone()]));
    network.run(60);
    let rounds = carried(&network, 3, &offer.bytes());
    assert!(rounds.len() >= 10, "{rounds:?}");
    assert!(
        rounds.windows(2).all(|two| two[1] - two[0] >= 4),
        "{rounds:?}"
    );
}

#[test]
fn a_member_with_many_commands_leaves_room_for_what_it_offers() {
    let mut network = Network::of(CALM, &[], |node| {
        offering(node).within(Quota::new(8, 8 << 20))
    });
    // Its blocks reach none of the others: what they carry waits.
    network.seats[3].hears = Vec::new();
    for tag in 0..64 {
        network.act(3, Event::given(command(tag, Command::LIMIT)));
    }
    network.run(2);
    let offer = post(4);
    network.act(3, Event::Posts(vec![offer.clone()]));
    network.run(60);
    let rounds = carried(&network, 3, &offer.bytes());
    // Two in the reach of a floor, once the commands of before it had it to
    // offer are past that.
    let late = rounds.iter().filter(|round| **round > 20).count();
    assert!(late >= 4, "{rounds:?}");
}
