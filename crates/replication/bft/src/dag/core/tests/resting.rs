//! How long a member holds an empty block back while its node applies a
//! height.

use super::*;

/// A member led by all that holds an empty block back 3 ns, and rests long
/// after its last command.
fn patient(node: u64) -> Config {
    brisk(node, 3, 1_000_000)
}

/// A network whose first member committed a command, and holds its next
/// block back for as long as its node may take to apply that, with the
/// ledger it is to apply.
fn applying() -> (Network, Applied) {
    let mut network = Network::of(CALM, &[], patient);
    network.run(6);
    let all = &network.seats[0].waits;
    assert!(all.iter().all(|one| one.patience() != held(64)));
    network.act(0, Event::given(command(1, 8)));
    while patience(&network) != Some(held(64)) {
        assert!(
            network.seats[0].core.round() < Round::new(30),
            "it never does"
        );
        if network.sent.is_empty() {
            network.time_out();
        }
        let (to, block) = network.sent.swap_remove(0);
        network.deliver(to, &block);
    }
    let mut committed = network.seats[0].committed.iter().filter_map(ledger);
    let last = committed.next_back().unwrap();
    (network, last)
}

/// What the first member of `network` waited for last.
fn patience(network: &Network) -> Option<Patience> {
    network.seats[0].waits.last().map(|one| one.patience())
}

/// The wait of a member that holds a block back `times` as long as it does
/// at the least.
fn held(times: u64) -> Patience {
    Patience::Brief(Duration::from_nanos(times.saturating_mul(3)))
}

#[test]
fn a_member_whose_node_applies_a_height_holds_empty_blocks_back_until_it_did() {
    let (mut network, left) = applying();
    // Its node applied it: the block that says so goes at once.
    let round = network.seats[0].core.round();
    network.act(0, Event::Applied(Attested::new(left, Applied::NONE)));
    assert_eq!(Some(network.seats[0].core.round()), round.next());
    // It said so, and holds the next back no longer than ever, though
    // nobody else did.
    network.seats[0].waits.clear();
    while ![Some(held(1)), Some(held(64))].contains(&patience(&network)) {
        assert!(
            network.seats[0].core.round() < Round::new(60),
            "it never does"
        );
        if network.sent.is_empty() {
            network.time_out();
        }
        let (to, block) = network.sent.swap_remove(0);
        network.deliver(to, &block);
    }
    assert_eq!(patience(&network), Some(held(1)));
}

#[test]
fn a_member_whose_node_applies_a_height_enough_others_did_goes_on_as_ever() {
    let (mut network, left) = applying();
    network.seats[0].waits.clear();
    for _ in 0..200 {
        for seat in [1, 2] {
            if network.seats[seat]
                .committed
                .iter()
                .filter_map(ledger)
                .any(|one| one == left)
            {
                network.act(seat, Event::Applied(Attested::new(left, Applied::NONE)));
            }
        }
        if patience(&network) == Some(held(1)) {
            return;
        }
        if network.sent.is_empty() {
            network.time_out();
        }
        let (to, block) = network.sent.swap_remove(0);
        network.deliver(to, &block);
    }
    panic!("it holds back as long still");
}
