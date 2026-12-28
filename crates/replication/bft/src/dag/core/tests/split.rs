//! Members whose blocks some hear late, for ever: no slot may wait for a
//! block that decides it round after round.

use super::*;
use crate::dag::rota::Rota;

/// The blocks of member 1, a leader, come to member 2 at once and to the
/// others only once they have made their next. Two of four vote for each,
/// and two to skip it, which decides nothing by itself: the members decide
/// those slots by the leader blocks of others three rounds on.
#[test]
fn a_leader_whose_votes_split_each_round_holds_up_no_epoch() {
    let all = |node| config(node).led_by_all();
    // The first epoch, one leading a round or all, and a later one.
    let shapes: [(&dyn Fn(u64) -> Config, usize); 4] = [
        (&config, 1),
        (&all, 4),
        (&|node| config(node).led_after(&votes()), 1),
        (&|node| all(node).led_after(&votes()), 3),
    ];
    for (member, ranks) in shapes {
        let mut split = Split::new(member);
        split.run(1..=40);
        // Two rounds on at the soonest, and after a turn of member 1 at
        // the top at the latest.
        let decided = split.decided;
        assert!(decided > ranks * 30, "{decided} of {ranks} a round");
        assert!(split.waited.is_empty(), "it goes on as soon as it may");
    }
}

/// With a new member at the top each round, of three, the leader three
/// rounds on is always the same: no slot of those is ever decided.
fn never(node: u64) -> Config {
    let mut config = config(node).led_after(&votes());
    config.rota = config.rota.changing();
    config
}

#[test]
fn a_member_that_decides_no_slot_for_long_waits_until_its_timer_runs_out() {
    let mut split = Split::new(never);
    split.run(1..=20);
    assert_eq!(split.decided, 0);
    // Whatever it holds, once no leader block committed for 16 rounds.
    let waited: Vec<u64> = split.waited.iter().map(|wait| wait.round().get()).collect();
    assert_eq!(waited, [16, 17, 18, 19, 20]);
    let of_leaders = |wait: &Wait| wait.patience() == Patience::Leaders;
    assert!(split.waited.iter().all(of_leaders));
    // Or once a quorum went on.
    let (last, next) = (Round::new(21), Round::new(22));
    let [one, two, three, four] = &mut split.cores[..] else {
        panic!("four members");
    };
    let blocks: Vec<&Block> = split.made.iter().collect();
    let held = receive(two, &blocks);
    assert_eq!(held.timer().map(Wait::round), Some(last));
    for core in [one, three, four] {
        assert_eq!(two.round(), last, "no quorum went on yet");
        let _soon = receive(core, &blocks[1..]);
        let gone = self::one(&core.handle(Event::Expired(last)));
        assert_eq!(gone.header().round(), next);
        let _heard = receive(two, &[&gone]);
    }
    assert_eq!(two.round(), next);
}

/// One member leads every round, and its block comes to the others late: they
/// skip its slot, each round. Every slot is decided, and nothing ever commits.
#[test]
fn members_that_skip_every_slot_for_long_wait_until_their_timer_runs_out() {
    // Whether member 2 goes on at once when it holds every block of the last
    // of `rounds` rounds.
    let leader = NodeId::new(1);
    let goes_on = |rounds: u64| {
        let led = |node| {
            let mut config = config(node);
            config.rota = Rota::new([leader], Rank::TOP);
            Core::new(config)
        };
        let mut cores: Vec<Core> = (1..=4).map(led).collect();
        let start = |core: &mut Core| one(&core.handle(Event::Start));
        let mut made: Vec<Block> = cores.iter_mut().map(start).collect();
        let mut skipped = 0;
        for round in (1..rounds).map(Round::new) {
            let (late, soon): (Vec<Block>, Vec<Block>) = std::mem::take(&mut made)
                .into_iter()
                .partition(|block| block.header().author() == leader);
            for told in [&soon, &late] {
                let heard = |core: &mut Core| waited(core, told, round);
                let steps: Vec<Step> = cores.iter_mut().flat_map(heard).collect();
                assert!(
                    steps.iter().all(|step| step.committed().is_empty()),
                    "no slot commits"
                );
                made.extend(steps.iter().flat_map(Step::made).cloned());
                skipped += slots(&steps);
            }
            assert_eq!(made.len(), 4, "each made its block after {round:?}");
        }
        assert!(
            skipped >= usize::try_from(rounds - 4).unwrap() * 4,
            "{skipped} are skipped"
        );
        let steps = in_turn(&mut cores[1], &made);
        steps.iter().any(|step| !step.made().is_empty())
    };
    assert!(goes_on(15), "it holds the leader's block");
    assert!(
        !goes_on(16),
        "but it waits, once none committed for 16 rounds"
    );
}

/// What `core` does as each of `blocks` comes to it, one after another.
fn in_turn<'a>(core: &mut Core, blocks: impl IntoIterator<Item = &'a Block>) -> Vec<Step> {
    blocks
        .into_iter()
        .map(|block| receive(core, &[block]))
        .collect()
}

/// The same, and then its timer for `round` runs out.
fn waited<'a>(
    core: &mut Core,
    blocks: impl IntoIterator<Item = &'a Block>,
    round: Round,
) -> Vec<Step> {
    let mut steps = in_turn(core, blocks);
    steps.push(core.handle(Event::Expired(round)));
    steps
}

/// How many slots `steps` decide.
fn slots(steps: &[Step]) -> usize {
    steps.iter().map(|step| step.decided().len()).sum()
}

/// Four members, which hear the blocks of the first late but for the
/// second.
struct Split {
    cores: Vec<Core>,
    /// The blocks of the last round, of which none was told.
    made: Vec<Block>,
    /// How many slots member 2 decided.
    decided: usize,
    /// The waits of member 2 with every block of the round in hand.
    waited: Vec<Wait>,
}

impl Split {
    fn new(member: impl Fn(u64) -> Config) -> Self {
        let mut cores: Vec<Core> = (1..=4).map(|node| Core::new(member(node))).collect();
        let start = |core: &mut Core| one(&core.handle(Event::Start));
        let made = cores.iter_mut().map(start).collect();
        Self {
            cores,
            made,
            decided: 0,
            waited: Vec::new(),
        }
    }

    /// Each round, each member hears of the others' last blocks, and waits
    /// no longer; and only then of that of member 1, but for member 2.
    fn run(&mut self, rounds: std::ops::RangeInclusive<u64>) {
        for round in rounds.map(Round::new) {
            let last = std::mem::take(&mut self.made);
            let (late, soon): (Vec<Block>, Vec<Block>) = last
                .into_iter()
                .partition(|block| block.header().author() == NodeId::new(1));
            // What member 2 did.
            let mut seen = Vec::new();
            for core in &mut self.cores {
                let near = core.node() == NodeId::new(2);
                let told = soon.iter().chain(late.iter().filter(|_| near));
                let steps = waited(core, told, round);
                self.made.extend(steps.iter().flat_map(Step::made).cloned());
                seen.extend(steps.into_iter().filter(|_| near));
            }
            let [heard @ .., _expired] = &seen[..] else {
                panic!("member 2 hears of each round");
            };
            self.waited.extend(heard.last().and_then(Step::timer));
            self.decided = self.decided.strict_add(slots(&seen));
            // They come in the end.
            for core in &mut self.cores {
                let step = receive(core, &late.iter().collect::<Vec<_>>());
                assert!(step.made().is_empty(), "it made its block before");
            }
            assert_eq!(self.made.len(), 4, "each made its block after {round:?}");
        }
    }
}
