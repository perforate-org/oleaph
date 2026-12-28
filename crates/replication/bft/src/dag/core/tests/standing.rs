//! Whether a member keeps up with the rounds the others make.

use super::*;

#[test]
fn a_member_sent_blocks_of_rounds_far_past_its_dag_is_behind_until_it_takes_them_in() {
    let mut network = Network::new(Weather { seed: 5, lost: 0 }, &[4]);
    // It leads the last round: they have waited for it in vain, and so
    // does it, once it holds all of theirs.
    network.run(46);
    let mut blocks: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| seat.kept.iter().cloned())
        .collect();
    blocks.sort_by_key(|block| std::cmp::Reverse(block.header().round()));
    let mut late = Core::new(config(4));
    assert_eq!(late.standing([]), Standing::Abreast);
    // One member's block of a round far on may be a faulty member's.
    let newest = &blocks[0];
    let _one = late.handle(Event::Received(Box::new(newest.clone())));
    assert_eq!(late.standing([]), Standing::Abreast, "one says so");
    // Two members' are one honest member's at least.
    let other = blocks
        .iter()
        .find(|block| block.header().author() != newest.header().author())
        .unwrap();
    let _two = late.handle(Event::Received(Box::new(other.clone())));
    assert_eq!(late.standing([]), Standing::Behind, "two say so");
    for block in &blocks {
        let _each = late.handle(Event::Received(Box::new(block.clone())));
    }
    let _start = late.handle(Event::Start);
    assert_eq!(late.standing([]), Standing::Abreast, "it caught up");
}

#[test]
fn a_member_back_is_behind_until_a_commit_takes_in_a_block_of_its_own() {
    let mut network = Network::new(Weather { seed: 7, lost: 0 }, &[4]);
    network.run(40);
    for seat in &network.seats {
        assert_eq!(seat.core.standing([]), Standing::Abreast, "theirs commit");
    }
    let kept: Vec<Block> = network
        .seats
        .iter()
        .flat_map(|seat| seat.kept.iter().cloned())
        .collect();
    network
        .seats
        .push(Seat::new(Core::new(config(4)), (1..=4).collect()));
    network.honest += 1;
    let back = network.seats.len() - 1;
    for block in kept {
        network.act(back, Event::Received(Box::new(block)));
    }
    network.act(back, Event::Start);
    let late = &network.seats[back].core;
    assert!(late.round() > Round::new(40), "it made a block abreast");
    assert_eq!(late.standing([]), Standing::Behind, "none of its commits");
    network.run(60);
    assert_eq!(
        network.seats[back].core.standing([]),
        Standing::Abreast,
        "the others took its blocks in"
    );
}

#[test]
fn a_member_the_others_say_are_far_past_its_dag_is_behind() {
    let late = Core::new(config(4));
    let far = Round::new(late.dag.reach().get() + super::super::LAGGING);
    let near = far.before().unwrap();
    assert_eq!(
        late.standing([(NodeId::new(2), far)]),
        Standing::Abreast,
        "one may lie"
    );
    assert_eq!(
        late.standing([(NodeId::new(2), far), (NodeId::new(3), near)]),
        Standing::Abreast,
        "one is near"
    );
    assert_eq!(
        late.standing([(NodeId::new(2), far), (NodeId::new(3), far)]),
        Standing::Behind,
        "two say so"
    );
}

#[test]
fn a_member_that_comes_back_under_load_leaves_the_others_writing_and_none_laden() {
    let mut network = Network::of(Weather { seed: 3, lost: 0 }, &[], shedding);
    heights(&mut network, 1..=4);
    // Member 3 goes down, after a block with a command that reached
    // none of the others; they write on without it.
    network.act(2, Event::given(command(9, 10)));
    let three = NodeId::new(3);
    network
        .sent
        .retain(|(_, block)| block.header().author() != three);
    let down = network.seats.remove(2);
    network.honest -= 1;
    heights(&mut network, 5..=10);
    // It comes back with what it wrote down, far behind them: they let
    // go the blocks after it, and its node takes the state they hold.
    let (base, blocks) = down.disk;
    let mut back = Core::resume(shedding(3), base.unwrap(), blocks, []);
    assert!(network.seats[0].core.left(back.round()));
    let (theirs, _) = network.seats[0].disk.clone();
    back.leap(theirs.unwrap());
    network.seats.insert(2, Seat::new(back, (1..=4).collect()));
    network.honest += 1;
    heights(&mut network, 11..=16);
    for seat in &network.seats {
        let last = seat.ran.last().map(|run| run[0]);
        assert_eq!(last, Some(16), "member {}", seat.core.node());
    }
    // With nothing more to commit, no block it holds or let go keeps a
    // member from resting.
    network.run(100);
    for seat in &network.seats {
        assert!(seat.core.drain.unladen(), "member {}", seat.core.node());
        assert_eq!(seat.core.standing([]), Standing::Abreast);
    }
}

#[test]
fn a_member_whose_last_taken_block_is_32_rounds_back_is_abreast_and_33_behind() {
    let mut network = Network::new(CALM, &[]);
    network.run(40);
    let core = &mut network.seats[0].core;
    let round = core.round().get();
    core.taken = Round::new(round - super::super::LAGGING);
    assert_eq!(core.standing([]), Standing::Abreast);
    core.taken = Round::new(round - super::super::LAGGING - 1);
    assert_eq!(core.standing([]), Standing::Behind);
}
