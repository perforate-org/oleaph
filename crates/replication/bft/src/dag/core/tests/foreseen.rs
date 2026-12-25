//! What a member foresees that it commits next.

use super::*;

/// Runs four members, each given commands now and then, but for `absent`,
/// until they made `rounds`, and returns of every sub-DAG with a height that
/// member 1's next blocks committed how many events before it was foreseen,
/// if it was, as it was committed.
fn foresight(weather: Weather, absent: &[u64], rounds: u64) -> Vec<Option<usize>> {
    let mut network = Network::new(weather, absent);
    for seat in 0..network.seats.len() {
        network.act(seat, Event::Start);
    }
    let mut foreseen: Vec<(usize, Subdag)> = Vec::new();
    let mut leads = Vec::new();
    let mut tag = 0_u8;
    for event in 0..20_000_usize {
        if network.seats[0].core.round() >= Round::new(rounds) {
            break;
        }
        if event.is_multiple_of(16) {
            tag = tag.wrapping_add(1);
            let seat = usize::from(tag % 4).min(network.seats.len().saturating_sub(1));
            let given = vec![command(tag, 8).into()];
            network.act(seat, Event::Given(given));
        }
        if event % 64 == 63 || network.sent.is_empty() {
            network.expire();
            continue;
        }
        let waiting = u64::try_from(network.sent.len()).unwrap();
        let pick = usize::try_from(network.draw(waiting)).unwrap();
        let (to, block) = network.sent.swap_remove(pick);
        let before = network.seats[0].committed.len();
        network.deliver(to, &block);
        let seat = &network.seats[0];
        for subdag in &seat.committed[before..] {
            if subdag.height().is_some() {
                let known = foreseen.iter().find(|(_, known)| known == subdag);
                leads.push(known.map(|(since, _)| event.saturating_sub(*since)));
            }
        }
        // Those it held to before stay with the event they came at.
        let now = seat.core.foreseen();
        foreseen.retain(|(_, known)| now.contains(known));
        for subdag in now {
            if !foreseen.iter().any(|(_, known)| *known == subdag) {
                foreseen.push((event, subdag));
            }
        }
    }
    leads
}

#[test]
fn a_member_foresees_what_it_commits_while_all_hear_each_other() {
    let leads = foresight(CALM, &[], 60);
    assert!(leads.len() > 30, "{leads:?}");
    let seen = leads.iter().flatten().count();
    assert!(seen * 10 >= leads.len() * 9, "{leads:?}");
}

#[test]
fn a_member_foresees_no_further_than_a_leader_that_is_silent() {
    let leads = foresight(CALM, &[4], 60);
    assert!(leads.len() > 20, "{leads:?}");
    assert!(leads.iter().any(Option::is_some), "{leads:?}");
}

#[test]
fn what_a_member_foresees_follows_what_it_committed() {
    let mut network = Network::new(CALM, &[]);
    network.run(12);
    for seat in &network.seats {
        let ahead = seat.core.foreseen();
        let last = seat.committed.last().unwrap();
        assert!(!ahead.is_empty(), "the last rounds are not decided");
        for (next, before) in ahead.iter().zip(std::iter::once(last).chain(&ahead)) {
            assert!(next.time() >= before.time());
            for block in next.blocks() {
                assert!(seat.core.block(*block).is_some(), "it holds all");
                assert!(
                    !seat
                        .committed
                        .iter()
                        .any(|old| old.blocks().contains(block))
                );
            }
        }
    }
}
