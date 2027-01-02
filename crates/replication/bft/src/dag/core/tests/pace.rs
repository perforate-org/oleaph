//! How long a member waits: for leaders, and for a command to carry.

use super::*;
use crate::dag::core::rest::LINGERS;

/// The first blocks of `nodes`, each as a member of its own makes it.
fn firsts(nodes: &[u64]) -> Vec<Block> {
    nodes
        .iter()
        .map(|node| Core::new(config(*node)).handle(Event::Start).made()[0].clone())
        .collect()
}

#[test]
fn a_member_waits_for_the_last_leaders_briefly_once_one_came() {
    let mut member = Core::new(brisk(2, 3, 0));
    let _first = member.handle(Event::Start);
    let mut steps: Vec<Step> = firsts(&[1, 3])
        .into_iter()
        .map(|block| member.handle(Event::Received(Box::new(block))))
        .collect();
    // Member 4 leads round 1 too: its block has not come.
    let waited = steps.pop().unwrap();
    assert!(waited.made().is_empty(), "it waits");
    let wait = waited.timer().unwrap();
    assert_eq!(wait.round(), Round::new(1));
    assert_eq!(wait.patience(), Patience::Brief(Duration::from_nanos(3)));
    // A member that waits for every leader asks for the long wait.
    let mut strict = Core::new(config(2).led_by_all());
    let _start = strict.handle(Event::Start);
    let long = firsts(&[1, 3])
        .into_iter()
        .map(|block| strict.handle(Event::Received(Box::new(block))))
        .last()
        .unwrap();
    assert_eq!(long.timer().unwrap().patience(), Patience::Leaders);
    // The brief wait runs out: it goes on, and counts no lapse of the
    // leaders.
    let after = member.handle(Event::Expired(Round::new(1)));
    assert_eq!(after.made().len(), 1, "its block of round 2");
    assert_eq!(member.lapses(), 0);
    assert!(member.brief.is_empty(), "it waits briefly after no round");
    // Without one leader's block, it waits for the leaders as long as
    // its timer runs: member 1 alone leads round 1 here.
    let mut one = Core::new(config(2).paced(Cadence::new(
        Duration::from_nanos(3),
        Duration::ZERO,
        Duration::ZERO,
    )));
    let _begin = one.handle(Event::Start);
    let unled = firsts(&[3, 4])
        .into_iter()
        .map(|block| one.handle(Event::Received(Box::new(block))))
        .last()
        .unwrap();
    assert_eq!(unled.timer().unwrap().patience(), Patience::Leaders);
}

/// A member led by all that waits 3 ns at least for the last leaders,
/// and holds no block back.
fn quick(node: u64) -> Config {
    let brief = Duration::from_nanos(3);
    let cadence = Cadence::new(brief, Duration::ZERO, Duration::ZERO);
    config(node).led_by_all().paced(cadence)
}

#[test]
fn a_wait_for_the_last_leaders_stretches_as_they_come_late() {
    // Each step on the network takes a nanosecond: leaders' blocks come
    // tens of steps apart.
    let mut network = Network::of(CALM, &[], quick);
    network.run(20);
    let briefs: Vec<Duration> = network.seats[0]
        .waits
        .iter()
        .filter_map(|one| match one.patience() {
            Patience::Brief(brief) => Some(brief),
            Patience::Leaders => None,
        })
        .collect();
    assert_eq!(briefs.first(), Some(&Duration::from_nanos(3)), "at first");
    assert!(
        briefs.iter().any(|brief| *brief > Duration::from_nanos(3)),
        "{briefs:?}"
    );
}

#[test]
fn a_member_waits_briefly_for_no_leader_that_made_no_block_of_late() {
    // Member 1 is silent, and leads every round with the others.
    let mut network = Network::of(CALM, &[1], quick);
    network.run(10);
    let waits = &network.seats[0].waits;
    let rounds: BTreeSet<u64> = waits.iter().map(|one| one.round().get()).collect();
    assert!(
        rounds.iter().all(|round| *round <= 2),
        "it waits for it in the first rounds alone: {rounds:?}"
    );
    assert!(network.seats[0].core.round() > Round::new(5), "it goes on");
}

#[test]
fn a_member_holds_an_empty_block_back_for_a_command_to_go_with() {
    let held = |member: &mut Core| {
        let _first = member.handle(Event::Start);
        let steps: Vec<Step> = firsts(&[1, 3, 4])
            .into_iter()
            .map(|block| member.handle(Event::Received(Box::new(block))))
            .collect();
        steps
            .into_iter()
            .filter_map(|step| step.timer())
            .next_back()
    };
    let mut member = Core::new(brisk(2, 3, 0));
    let wait = held(&mut member).unwrap();
    assert_eq!(wait.patience(), Patience::Brief(Duration::from_nanos(3)));
    assert_eq!(member.round(), Round::new(1), "no block of round 2 yet");
    let given = member.handle(Event::given(command(7, 3)));
    assert_eq!(given.made().len(), 1, "a command makes it at once");
    assert!(given.made()[0].batch().commands().eq(&[command(7, 3)]));
    assert!(member.brief.is_empty(), "it forgets the hold");
    // The hold runs out with no command: the block carries none.
    let mut idle = Core::new(brisk(2, 3, 0));
    let _wait = held(&mut idle).unwrap();
    let after = idle.handle(Event::Expired(Round::new(1)));
    assert_eq!(after.made().len(), 1);
    assert!(after.made()[0].batch().commands().next().is_none());
    // Nor is a block held back that says a ledger the last did not.
    let mut saying = Core::new(brisk(2, 3, 0));
    let _held = held(&mut saying).unwrap();
    let applied = Applied::new(Height::ZERO, Digest::new([5; 32]));
    let said = saying.handle(Event::Applied(Attested::new(applied, Applied::NONE)));
    assert_eq!(said.made().len(), 1, "it says so at once");
    // A member that holds nothing back makes it with the last block.
    let mut eager = Core::new(config(2).led_by_all());
    let _waits = held(&mut eager);
    assert_eq!(eager.round(), Round::new(2));
}

#[test]
fn a_member_that_halts_makes_no_block_and_goes_on_with_what_it_was_given() {
    let mut member = Core::new(config(2));
    let first = member.handle(Event::Start);
    assert_eq!(first.made().len(), 1);
    let halts = member.handle(Event::Makes(Making::Halts));
    let given = member.handle(Event::given(command(7, 3)));
    let steps = firsts(&[1, 3, 4])
        .into_iter()
        .map(|block| member.handle(Event::Received(Box::new(block))));
    let steps: Vec<Step> = [halts, given].into_iter().chain(steps).collect();
    assert!(steps.iter().all(|step| step.made().is_empty()));
    assert!(member.round() == Round::new(1) && steps[4].taken().len() == 1);
    let once = member.handle(Event::Makes(Making::Once));
    assert_eq!(once.made().len(), 1, "at once");
    assert_eq!(once.made()[0].header().round(), Round::new(2));
    assert!(once.made()[0].batch().commands().eq(&[command(7, 3)]));
}

#[test]
fn a_member_that_makes_one_block_halts_until_it_is_told_to_go_on() {
    let mut network = Network::of(CALM, &[], |node| config(node).led_by_all());
    // The run is as long as the first three take.
    network.honest = 3;
    network.act(3, Event::Makes(Making::Once));
    network.run(6);
    assert_eq!(network.seats[3].core.round(), Round::new(1));
    network.act(3, Event::Makes(Making::Once));
    network.run(12);
    let made = network.seats[3].kept.iter();
    let own = made.filter(|block| block.header().author() == NodeId::new(4));
    assert_eq!(own.count(), 2, "one each time");
    network.act(3, Event::Makes(Making::Goes));
    network.honest = 4;
    network.run(18);
}

/// A member of a committee all of whose members lead every round, that
/// may linger 5000 nanoseconds after its last command.
fn lingering(node: u64) -> Config {
    resting(node).led_by_all().paced(Cadence::new(
        Duration::from_nanos(1),
        Duration::from_nanos(1),
        Duration::from_micros(5),
    ))
}

#[test]
fn a_member_that_lingers_carries_a_command_with_its_next_block_and_rests_later() {
    // With `brief`, the round after the one a member is in when given a
    // second command: its block of that round carries it.
    let second = |member: fn(u64) -> Config| {
        let mut network = Network::of(CALM, &[], member);
        network.act(0, Event::given(command(1, 3)));
        let _rests = network.rest_within(110);
        let round = network.seats[0].core.round().get();
        network.act(0, Event::given(command(2, 3)));
        network.run(round + 1);
        let block = made(&network, 1, round + 1);
        let carried = block.batch().commands().cloned().collect::<Vec<_>>();
        network.rest();
        carried
    };
    // Resting at once, the first block after carries nothing.
    assert_eq!(second(resting), []);
    assert_eq!(second(lingering), [command(2, 3)]);
}

#[test]
fn a_member_lingers_for_few_rounds_however_long_it_may() {
    fn patient(node: u64) -> Config {
        let brief = Duration::from_nanos(1);
        let cadence = Cadence::new(brief, brief, Duration::from_secs(3_600));
        resting(node).led_by_all().paced(cadence)
    }
    // How many rounds a command takes until all rest.
    let rounds = |member: fn(u64) -> Config| {
        let mut network = Network::of(CALM, &[], member);
        network.act(0, Event::given(command(1, 3)));
        network.rest();
        network.seats[0].core.round().get()
    };
    let [least, lingered] = [rounds(resting), rounds(patient)];
    assert!(lingered > least, "{least}, {lingered}");
    assert!(lingered <= least + LINGERS + 2, "{least}, {lingered}");
}
