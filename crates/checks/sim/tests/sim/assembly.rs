//! The DAG consensus under faults: a committee of [`oleaph_bft::dag`]
//! members on a network that loses and delays blocks, with members cut
//! off, members that lose power, and a member that makes two blocks a
//! round. No two members may decide a slot differently, none that
//! follows the rules may make a second block of a round, and once the
//! network is whole the committee commits again.
//!
//! `OLEAPH_SIM_SEEDS=<n>` runs more seeds than the default, and
//! `OLEAPH_SIM_SEED=<seed>` runs just one, to reproduce a failure.
#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeSet;

use oleaph_bft::dag::{Batch, Command, Decision, Depth, Parcel, Quota, Round, Scores, Subdag};
use oleaph_bft::{Epoch, Height};
use oleaph_consensus::NodeId;
use oleaph_sim::{Assembly, Rng, Weather, each_seed};

const DEFAULT_SEEDS: u64 = 2;
/// How long the committee runs between two faults, in ticks.
const PHASE: u64 = 40;
/// How many faults a run has.
const PHASES: u64 = 12;
/// How long a whole network is given to commit again.
const CALM: u64 = 400;
/// No committee here has more members.
const MOST_MEMBERS: u64 = 7;

fn seeds() -> Vec<u64> {
    oleaph_sim::seeds(DEFAULT_SEEDS, &[]).unwrap()
}

fn commits(assembly: &Assembly) -> usize {
    assembly
        .decided()
        .iter()
        .filter(|(_, decision)| matches!(decision, Decision::Commit(_)))
        .count()
}

/// The seeds of the scenario of resting members under every fault, with
/// one where a member lacked the liar's vote that showed a claim, and no
/// block that named it came once the others rested: it has to ask the
/// member that claims for all the blocks of that round it holds, the
/// liar's other one among them.
fn resting_seeds() -> Vec<u64> {
    oleaph_sim::seeds(DEFAULT_SEEDS, &[150]).unwrap()
}

/// A network of the seed: up to three blocks in ten lost, up to five
/// ticks late.
fn weather(rng: &mut Rng) -> Weather {
    Weather::new(rng.between(0, 300), rng.between(0, 5))
}

/// Runs `assembly` until it is `done`: as long as a whole network is
/// given at most, which may be slow.
fn run_until(assembly: &mut Assembly, done: impl Fn(&Assembly) -> bool) {
    for _ in (0..CALM).step_by(10) {
        if done(assembly) {
            return;
        }
        assembly.run(10).unwrap();
    }
}

/// Runs `assembly` until `count` commands have run.
fn run_all(assembly: &mut Assembly, count: usize) {
    run_until(assembly, |so_far| so_far.commands().len().ge(&count));
}

/// The last height `assembly` committed.
fn top(assembly: &Assembly) -> Option<Height> {
    let committed = assembly.committed();
    committed.iter().filter_map(Subdag::height).max()
}

/// Checks that a member gets a certificate of the last height `assembly`
/// committed: it may have only just now.
fn certifies(assembly: &mut Assembly, seed: u64) {
    run_until(assembly, |so_far| so_far.certified() == top(so_far));
    assert_eq!(assembly.certified(), top(assembly), "seed {seed}");
}

/// Runs `assembly` and checks that it commits more than it had.
fn commits_on(assembly: &mut Assembly, seed: u64) {
    let before = commits(assembly);
    assembly.run(CALM).unwrap();
    assert!(
        commits(assembly) > before,
        "seed {seed}: nothing commits on a whole network"
    );
}

/// One fault of the seed's choice: a member cut off, all joined again,
/// a member without power, or none.
fn fault(assembly: &mut Assembly, rng: &mut Rng, members: u64) {
    let member = NodeId::new(rng.between(1, members));
    match rng.below(4) {
        0 => assembly.isolate(member),
        1 => assembly.heal(),
        2 => drop(assembly.power_loss(member).unwrap()),
        _ => {}
    }
}

/// One time in four, a member loses power: it starts again with the
/// blocks on its disk.
fn outage(assembly: &mut Assembly, rng: &mut Rng, members: u64) {
    if rng.below(4) == 0 {
        let member = NodeId::new(rng.between(1, members));
        let _lost = assembly.power_loss(member).unwrap();
    }
}

/// The round of each member's last block.
fn rounds(assembly: &Assembly, members: u64) -> Vec<Option<Round>> {
    (1..=members)
        .map(|member| assembly.round(NodeId::new(member)))
        .collect()
}

/// The `count`th command a client gives: no two are the same.
fn command(count: u64) -> Command {
    Command::new(count.to_le_bytes().to_vec()).unwrap()
}

/// Checks that the heights of `assembly` are counted from 1, none left
/// out, each a sub-DAG with commands, or the first of an epoch after
/// the first, at a time after the one before, and that no command of a
/// member that follows the rules runs twice: then the commands, sorted.
fn ledger(assembly: &Assembly, seed: u64) -> Vec<Command> {
    let entries: Vec<_> = assembly
        .committed()
        .iter()
        .filter_map(|subdag| subdag.height().zip(subdag.time()))
        .collect();
    let heights = entries.iter().map(|(height, _)| height.get());
    assert!(heights.eq((1..).take(entries.len())), "seed {seed}");
    assert!(
        entries.is_sorted_by(|(_, one), (_, next)| one < next),
        "seed {seed}"
    );
    let mut commands = assembly.commands();
    // Counted to an end, so that a member there is not is told of as a
    // failure and not looked past for good.
    let later = (1..=MOST_MEMBERS)
        .map_while(|member| assembly.epoch(NodeId::new(member)))
        .max()
        .map_or(0, |epoch| usize::try_from(epoch.get()).unwrap());
    assert!(
        commands.len().saturating_add(later) >= entries.len(),
        "seed {seed}"
    );
    commands.sort();
    let told = assembly.commands_told_once();
    let once: BTreeSet<&[u8]> = told.iter().map(Command::as_bytes).collect();
    assert_eq!(once.len(), told.len(), "seed {seed}: a command runs twice");
    commands
}

/// The scenarios, under a name the other simulations' job leaves out.
mod dag {
    use super::*;

    #[test]
    fn a_calm_committee_commits_the_block_of_every_round() {
        for members in [4, 7] {
            let mut assembly = Assembly::new(0, members, Weather::default()).unwrap();
            assembly.run(200).unwrap();
            let decided = assembly.decided();
            assert!(decided.len() > 20, "{members} members decide too little");
            assert_eq!(commits(&assembly), decided.len());
            // Each block goes to each of the others once, or little
            // more: with its author's next, and no member shows another
            // what that one is known to hold.
            let rounds = assembly.round(NodeId::new(1)).unwrap().get();
            let once = rounds * members * (members - 1);
            let carried = assembly.carried();
            assert!(
                carried >= once && carried * 2 <= once * 3,
                "{members} members send {carried} blocks, {once} once to each"
            );
        }
    }

    #[test]
    fn a_member_given_more_commands_than_may_wait_runs_them_all_in_order() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            // Two blocks with commands of a member wait for the leaders
            // at most: its next carry none, and the others take in none
            // of its that does.
            let quota = Quota::new(2, 1 << 30);
            let mut assembly = Assembly::rationed(seed, members, weather(&mut rng), quota).unwrap();
            // One every tick, to a member that makes a block every few:
            // each of its blocks that may carries those that came since.
            let member = NodeId::new(rng.between(1, members));
            let given: Vec<Command> = (0..PHASE).map(command).collect();
            for command in &given {
                assembly.submit(member, command.clone()).unwrap();
                assembly.run(1).unwrap();
            }
            run_all(&mut assembly, given.len());
            assert_eq!(assembly.commands(), given, "seed {seed}");
            // No member has two faces here: each was told its own once.
            assert_eq!(assembly.commands_told_once(), given, "seed {seed}");
        })
        .unwrap();
    }

    #[test]
    fn the_commands_too_long_for_a_block_run_once_whatever_the_network_loses() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::new(seed, members, weather(&mut rng)).unwrap();
            // Each a few bytes longer than a block carries, to a member
            // of the seed's choice, with a command before it.
            let given: Vec<Parcel> = (1..=4_u8)
                .map(|tag| Parcel::new(&vec![tag; (Batch::LIMIT >> 2) + usize::from(tag)]).unwrap())
                .collect();
            for (count, parcel) in (0..).zip(&given) {
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command(count)).unwrap();
                assembly.consign(member, parcel.clone()).unwrap();
                assembly.run(rng.between(0, 3)).unwrap();
            }
            run_until(&mut assembly, |so_far| {
                so_far.parcels().len().ge(&given.len())
            });
            // Each once.
            let mut ran = assembly.parcels();
            ran.sort_by_key(|parcel| parcel.bytes().len());
            assert_eq!(ran, given, "seed {seed}");
            let mut commands = assembly.commands();
            commands.sort();
            let before: Vec<Command> = (0..4).map(command).collect();
            assert_eq!(commands, before, "seed {seed}");
        })
        .unwrap();
    }

    #[test]
    fn a_member_that_was_cut_off_asks_for_the_commands_a_block_names() {
        let away = NodeId::new(4);
        let mut assembly = Assembly::new(0, 4, Weather::default()).unwrap();
        assembly.run(10).unwrap();
        assembly.isolate(away);
        let parcel = Parcel::new(&vec![7; (Batch::LIMIT >> 2) + 1]).unwrap();
        assembly.consign(NodeId::new(1), parcel.clone()).unwrap();
        assembly.run(40).unwrap();
        assert_eq!(assembly.parcels(), [parcel]);
        let ahead = commits(&assembly);
        let stuck = assembly.given(away).unwrap();
        assert!(stuck < ahead);
        // The parcel went while it was away: it is sent the blocks it
        // missed, and takes in none after the one that names the parcel
        // until it has asked for that.
        assembly.heal();
        assembly.run(40).unwrap();
        assert!(assembly.given(away).unwrap() >= ahead);
        // The author finds its block and the parcel on its disk after
        // a loss of power, and makes no other block of that round.
        let _lost = assembly.power_loss(NodeId::new(1)).unwrap();
        assembly.run(40).unwrap();
        assert!(assembly.given(NodeId::new(1)).unwrap() >= ahead);
    }

    #[test]
    fn no_committee_has_three_members_and_a_spare_fault() {
        assert!(Assembly::new(0, 0, Weather::default()).is_err());
    }

    #[test]
    fn members_agree_whatever_the_network_loses_and_delays() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::new(seed, members, weather(&mut rng)).unwrap();
            // Commands to any member, now and then: all of them run.
            let given: Vec<Command> = (0..30).map(command).collect();
            for command in &given {
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command.clone()).unwrap();
                assembly.run(rng.between(0, 4)).unwrap();
            }
            commits_on(&mut assembly, seed);
            assert_eq!(ledger(&assembly, seed), given, "seed {seed}");
            // The members say what they applied, and on a whole network
            // their word certifies the ledger up to its last height.
            certifies(&mut assembly, seed);
            assert!(assembly.certified().is_some(), "seed {seed}");
            assert!(
                assembly
                    .committed()
                    .iter()
                    .any(|subdag| subdag.height().is_none())
            );
        })
        .unwrap();
    }

    #[test]
    fn a_member_that_was_cut_off_catches_up() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let mut assembly = Assembly::new(seed, 4, weather(&mut rng)).unwrap();
            let away = NodeId::new(rng.between(1, 4));
            assembly.isolate(away);
            assembly.run(150).unwrap();
            let stuck = assembly.round(away).unwrap();
            let ahead = commits(&assembly);
            assert!(ahead > 0, "seed {seed}: three of four commit nothing");
            assert!(
                stuck <= Round::new(2),
                "seed {seed}: the member makes blocks while it is cut off"
            );
            assembly.heal();
            assembly.run(CALM).unwrap();
            assert!(
                assembly.round(away).unwrap() > stuck,
                "seed {seed}: the member makes no block once it is back"
            );
            assert!(
                assembly.given(away).unwrap() >= ahead,
                "seed {seed}: the member does not learn what the others committed"
            );
        })
        .unwrap();
    }

    #[test]
    fn members_agree_though_one_makes_two_blocks_a_round() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::new(seed, members, weather(&mut rng)).unwrap();
            let liar = NodeId::new(rng.between(1, members));
            assembly.two_faced(liar).unwrap();
            commits_on(&mut assembly, seed);
            assert!(
                assembly.doubled(liar) > 1,
                "seed {seed}: the member made one block a round"
            );
        })
        .unwrap();
    }

    #[test]
    fn a_member_that_loses_power_makes_no_second_block_of_a_round() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let mut assembly = Assembly::new(seed, 4, weather(&mut rng)).unwrap();
            for _ in 0..PHASES {
                assembly.run(rng.between(1, PHASE)).unwrap();
                let _lost = assembly.power_loss(NodeId::new(rng.between(1, 4))).unwrap();
            }
            commits_on(&mut assembly, seed);
        })
        .unwrap();
    }

    #[test]
    fn members_agree_under_every_fault_at_once() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::new(seed, members, weather(&mut rng)).unwrap();
            let liar = NodeId::new(rng.between(1, members));
            assembly.two_faced(liar).unwrap();
            for phase in 0..PHASES {
                fault(&mut assembly, &mut rng, members);
                // A member that loses power forgets the commands it was
                // given, and the liar may leave its out, or run it twice:
                // the others run, none twice.
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command(phase)).unwrap();
                assembly.run(rng.between(1, PHASE)).unwrap();
            }
            assembly.heal();
            commits_on(&mut assembly, seed);
            assert!(assembly.round(liar).unwrap() > Round::FIRST);
            let run = ledger(&assembly, seed);
            assert!(
                run.iter()
                    .all(|one| (0..PHASES).any(|phase| *one == command(phase)))
            );
        })
        .unwrap();
    }

    #[test]
    fn members_that_let_old_blocks_go_agree_and_run_the_commands() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = 4;
            // A member that falls two floors behind the others finds no
            // one to send it what it lacks, until members send each other
            // the state of a checkpoint: the floors are deep enough that
            // none does here.
            let depth = Depth::new(16);
            let mut assembly = Assembly::reaching(seed, members, weather(&mut rng), depth).unwrap();
            let liar = NodeId::new(rng.between(1, members));
            assembly.two_faced(liar).unwrap();
            for phase in 0..PHASES {
                outage(&mut assembly, &mut rng, members);
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command(phase)).unwrap();
                assembly.run(rng.between(1, PHASE)).unwrap();
            }
            commits_on(&mut assembly, seed);
            assembly.run(2 * CALM).unwrap();
            let honest = (1..=members).map(NodeId::new).filter(|one| *one != liar);
            let honest: Vec<NodeId> = honest.collect();
            for member in &honest {
                let last = assembly.round(*member).unwrap();
                assert!(last > Round::new(48), "seed {seed}: {member} at {last:?}");
            }
            // A last height, more than two floors past the first rounds:
            // once their nodes hold its state, the members start again
            // there, and keep what that takes.
            assembly.submit(honest[0], command(PHASES)).unwrap();
            assembly.run(2 * CALM).unwrap();
            let run = ledger(&assembly, seed);
            assert!(
                run.iter()
                    .all(|one| (0..=PHASES).any(|phase| *one == command(phase)))
            );
            assert!(run.contains(&command(PHASES)), "seed {seed}");
            // Each that follows the rules holds none of the first rounds.
            for member in honest {
                let last = assembly.round(member).unwrap();
                let old: usize = (1..=8)
                    .map(|round| assembly.holds(member, Round::new(round)))
                    .sum();
                assert_eq!(old, 0, "seed {seed}: {member} keeps {old} old blocks");
                let new = assembly.holds(member, last);
                assert!(new > 0, "seed {seed}: {member} holds its last");
                let stranger = NodeId::new(members + 1);
                assert_eq!(assembly.holds(stranger, last), 0, "no such member");
            }
        })
        .unwrap();
    }

    #[test]
    fn a_member_cut_off_past_what_the_others_keep_takes_their_state_and_goes_on() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = 4;
            let depth = Depth::new(4);
            let mut assembly = Assembly::reaching(seed, members, weather(&mut rng), depth).unwrap();
            // One member hears nothing while the others commit height
            // after height, and let go of the blocks before.
            let late = NodeId::new(rng.between(1, members));
            let other = NodeId::new(late.get() % members + 1);
            assembly.isolate(late);
            let behind = assembly.round(late).unwrap();
            let far = (0..4 * PHASES).any(|phase| {
                assembly.submit(other, command(phase)).unwrap();
                assembly.run(PHASE).unwrap();
                let ahead = assembly.round(other).unwrap();
                phase >= PHASES && ahead.get() > behind.get() + 24
            });
            assert!(far, "seed {seed}");
            assert_eq!(assembly.leaps(), 0, "seed {seed}");
            // No blocks bring it up: it takes the state the others hold,
            // and the blocks since.
            assembly.heal();
            assembly.run(2 * CALM).unwrap();
            assert!(assembly.leaps() > 0, "seed {seed}");
            // A command it is given runs, as the others' do.
            assembly.submit(late, command(4 * PHASES)).unwrap();
            assembly.run(2 * CALM).unwrap();
            let run = ledger(&assembly, seed);
            assert!(run.contains(&command(4 * PHASES)), "seed {seed}");
            // It keeps up. In bad weather any member trails by a few rounds
            // for an instant, so one look does not tell.
            let rounds =
                |now: &Assembly| [late, other].map(|member| now.round(member).unwrap().get());
            let keeps_up = |now: &Assembly| {
                let [last, top] = rounds(now);
                last + 4 > top
            };
            run_until(&mut assembly, keeps_up);
            assert!(keeps_up(&assembly), "seed {seed}: {:?}", rounds(&assembly));
        })
        .unwrap();
    }

    #[test]
    fn the_members_go_on_to_the_next_epoch_and_one_that_was_cut_off_follows() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = 4;
            // Every other seed, the members let old blocks go: one a
            // member of the next epoch shows a state then takes none
            // of another epoch's as its own.
            let weather = weather(&mut rng);
            let mut assembly = if seed.is_multiple_of(2) {
                Assembly::new(seed, members, weather).unwrap()
            } else {
                Assembly::reaching(seed, members, weather, Depth::new(4)).unwrap()
            };
            let late = NodeId::new(rng.between(1, members));
            let other = NodeId::new(late.get() % members + 1);
            let third = NodeId::new(other.get() % members + 1);
            // One member hears nothing while the others commit, and
            // end the epoch.
            let next = Some(Epoch::new(1));
            assembly.isolate(late);
            for count in 0..4 {
                assembly.submit(other, command(count)).unwrap();
                assembly.run(PHASE).unwrap();
            }
            assembly.end_epoch(other, command(100)).unwrap();
            run_until(&mut assembly, |so_far| so_far.epoch(other) == next);
            run_until(&mut assembly, |so_far| so_far.epoch(third) == next);
            assert_eq!(assembly.epoch(other), next, "seed {seed}");
            assert_eq!(assembly.epoch(third), next, "seed {seed}");
            assert_eq!(assembly.epoch(late), Some(Epoch::FIRST), "seed {seed}");
            // They commit in the next epoch, and one of them starts
            // again in it after it lost power.
            for count in 4..8 {
                assembly.submit(other, command(count)).unwrap();
                assembly.run(PHASE).unwrap();
            }
            let _lost = assembly.power_loss(third).unwrap();
            commits_on(&mut assembly, seed);
            assert_eq!(assembly.epoch(third), next, "seed {seed}");
            // One of them may have been behind when the epoch ended,
            // and have taken the state already.
            let before = assembly.leaps();
            // No block of the epoch that ended brings the member that
            // was cut off up: it takes the state the others hold, and
            // sits in the next epoch with their leaders.
            assembly.heal();
            assembly.run(2 * CALM).unwrap();
            assert_eq!(assembly.epoch(late), next, "seed {seed}");
            assert!(assembly.leaps() > before, "seed {seed}");
            // A command it is given runs. Where the floor is shallow
            // and blocks are lost, no leader may reach the block that
            // carries one before it sinks under the floor: the client
            // gives the command again, as another.
            let given = (200..204).any(|count| {
                assembly.submit(late, command(count)).unwrap();
                assembly.run(CALM).unwrap();
                assembly.commands().contains(&command(count))
            });
            assert!(given, "seed {seed}");
            // The heights go on from the epoch that ended, and each
            // command ran once.
            let run = ledger(&assembly, seed);
            for count in [4, 5, 6, 7, 100] {
                assert!(run.contains(&command(count)), "seed {seed}: {count}");
            }
            // It keeps up from there: a block or two may be lost on
            // the way just now.
            let last = assembly.round(late).unwrap();
            let top = assembly.round(other).unwrap();
            assert!(
                last.get() + 8 > top.get(),
                "seed {seed}: {last:?} of {top:?}"
            );
        })
        .unwrap();
    }

    #[test]
    fn a_member_far_behind_asks_for_the_next_burst_once_it_took_one_in() {
        // Members say how far they hold blocks every 84 ticks here, and a
        // message takes 21 at most.
        let mut assembly = Assembly::new(0, 4, Weather::new(0, 20)).unwrap();
        let (away, other) = (NodeId::new(4), NodeId::new(1));
        assembly.isolate(away);
        while assembly.round(other).unwrap() < Round::new(700) {
            assembly.run(100).unwrap();
        }
        assembly.heal();
        let mut ticks = 0_u64;
        while assembly.round(away).unwrap().get() + 8 < assembly.round(other).unwrap().get() {
            assembly.run(1).unwrap();
            ticks += 1;
        }
        // Eleven bursts of 64 rounds, each asked for as soon as the last
        // came: one each time it says what it holds takes over 1600.
        assert!(ticks < 700, "{ticks} ticks");
    }

    #[test]
    fn each_round_of_silent_leaders_on_end_is_waited_for_twice_as_long() {
        let ticks = |silent: [u64; 2]| {
            let mut assembly = Assembly::new(0, 7, Weather::default()).unwrap();
            for member in silent {
                assembly.isolate(NodeId::new(member));
            }
            // Twenty-one rounds, each member's turn to lead three once, and
            // one more to be past the last of them.
            let mut ticks = 0_u64;
            while assembly.round(NodeId::new(1)).unwrap() < Round::new(22) {
                assembly.run(1).unwrap();
                ticks += 1;
            }
            ticks
        };
        // Each leads three rounds on end: the first is waited for four
        // ticks, the next eight and then sixteen, as no slot commits
        // between. One does between two silent leaders apart, and the waits
        // for the second begin again. Two in a row go on to 32 ticks, the
        // longest, for each round of the second.
        let apart = ticks([3, 6]);
        let together = ticks([3, 4]);
        assert_eq!(apart, 21 + 2 * (4 + 8 + 16));
        assert_eq!(together, 21 + (4 + 8 + 16) + 3 * 32);
    }

    #[test]
    fn a_member_back_among_resting_ones_is_sent_what_it_missed() {
        let mut assembly = Assembly::resting(0, 4, Weather::default()).unwrap();
        let away = NodeId::new(3);
        assembly.isolate(away);
        assembly.submit(NodeId::new(1), command(1)).unwrap();
        assembly.run(CALM).unwrap();
        // The three run the command and rest: they make no block more.
        assert_eq!(ledger(&assembly, 0), [command(1)]);
        let there = assembly.round(NodeId::new(1)).unwrap();
        assert!(there > Round::FIRST);
        assert_eq!(assembly.round(away), Some(Round::FIRST));
        let done = assembly.given(NodeId::new(1)).unwrap();
        // Back among them, the member says how far it holds blocks, and
        // is sent what it missed, though no block is made to bring it.
        let before = assembly.carried();
        assembly.heal();
        assembly.run(CALM).unwrap();
        assert!(assembly.given(away).unwrap() >= done);
        // It may make a block before all it missed came, and the three
        // answer it with a round or two: then all rest again.
        let rested = assembly.round(NodeId::new(1)).unwrap();
        assert!(rested <= Round::new(there.get() + 2), "{rested:?}");
        let came = assembly.carried() - before;
        assembly.run(CALM).unwrap();
        assert_eq!(assembly.round(NodeId::new(1)), Some(rested));
        assert_eq!(assembly.carried() - before, came);
        // Each of the three sent it the blocks it made, and at most once
        // more those it asked for by name while they were on their way:
        // what the members say all the while they rest carries no block.
        let made = there.get() * 3;
        let news = (rested.get() - there.get() + 1) * 4 * 3;
        assert!(
            (made..=made * 2 + news).contains(&came),
            "{came} blocks to round {there:?} and {rested:?}"
        );
    }

    #[test]
    fn members_decide_at_their_pace_whatever_the_network_loses() {
        // Seven members, three blocks in ten lost, up to six ticks on
        // the way: a member that waits for a lost block as long as its
        // timer runs votes for no leader, and nothing is decided. It
        // asks for the block when the others of the round have come.
        let decided: usize = (0..3)
            .map(|seed| {
                let mut assembly = Assembly::new(seed, 7, Weather::new(300, 5)).unwrap();
                assembly.run(600).unwrap();
                commits(&assembly)
            })
            .sum();
        assert!(decided >= 91, "{decided} decided");
    }

    #[test]
    fn an_idle_committee_rests_and_wakes_for_a_command() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::resting(seed, members, weather(&mut rng)).unwrap();
            // With no command, no member makes a block.
            assembly.run(PHASE).unwrap();
            assert_eq!(
                rounds(&assembly, members),
                vec![Some(Round::FIRST); rounds(&assembly, members).len()]
            );
            for last in 1..=3 {
                // A command wakes them: it runs, each member says it
                // applied it and gets a certificate of the ledger.
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command(last)).unwrap();
                assembly.run(CALM).unwrap();
                assert_eq!(
                    ledger(&assembly, seed).len(),
                    usize::try_from(last).unwrap()
                );
                assert_eq!(top(&assembly), Some(Height::new(last)), "seed {seed}");
                assert_eq!(assembly.certified(), top(&assembly), "seed {seed}");
                // Then they rest again.
                let before = rounds(&assembly, members);
                assembly.run(CALM).unwrap();
                assert_eq!(rounds(&assembly, members), before, "seed {seed}");
            }
        })
        .unwrap();
    }

    #[test]
    fn resting_members_run_every_command_under_every_fault_at_once() {
        let _runs = each_seed(&resting_seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::resting(seed, members, weather(&mut rng)).unwrap();
            let liar = NodeId::new(rng.between(1, members));
            assembly.two_faced(liar).unwrap();
            for phase in 0..PHASES {
                fault(&mut assembly, &mut rng, members);
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command(phase)).unwrap();
                assembly.run(rng.between(1, PHASE)).unwrap();
            }
            assembly.heal();
            // A last command, to a member that keeps it: on a whole
            // network it runs, though the others were at rest.
            let honest = (1..=members)
                .map(NodeId::new)
                .find(|member| *member != liar);
            assembly.submit(honest.unwrap(), command(PHASES)).unwrap();
            assembly.run(CALM).unwrap();
            let run = ledger(&assembly, seed);
            assert!(run.contains(&command(PHASES)), "seed {seed}");
            certifies(&mut assembly, seed);
        })
        .unwrap();
    }

    #[test]
    fn brisk_members_run_every_command_under_every_fault_at_once() {
        let _runs = each_seed(&seeds(), |seed| {
            let mut rng = Rng::new(seed);
            let members = *rng.pick(&[4, 7]).unwrap();
            let mut assembly = Assembly::brisk(seed, members, weather(&mut rng)).unwrap();
            let liar = NodeId::new(rng.between(1, members));
            assembly.two_faced(liar).unwrap();
            for phase in 0..PHASES {
                fault(&mut assembly, &mut rng, members);
                let member = NodeId::new(rng.between(1, members));
                assembly.submit(member, command(phase)).unwrap();
                assembly.run(rng.between(1, PHASE)).unwrap();
            }
            assembly.heal();
            let honest = (1..=members)
                .map(NodeId::new)
                .find(|member| *member != liar);
            assembly.submit(honest.unwrap(), command(PHASES)).unwrap();
            assembly.run(CALM).unwrap();
            let run = ledger(&assembly, seed);
            assert!(run.contains(&command(PHASES)), "seed {seed}");
            certifies(&mut assembly, seed);
        })
        .unwrap();
    }

    #[test]
    fn brisk_members_wait_for_a_silent_leader_only_briefly() {
        let rounds = |assembly: &mut Assembly| {
            assembly.isolate(NodeId::new(3));
            for count in 0..20 {
                assembly.submit(NodeId::new(1), command(count)).unwrap();
                assembly.run(10).unwrap();
            }
            assembly.round(NodeId::new(1)).unwrap().get()
        };
        // One leader a round waits the four ticks of its timer for the
        // silent one's rounds, one in four. Every member leads every
        // round when brisk, the silent one too: each round waits a
        // tick for it past its blocks, and no timer runs out.
        let strict = rounds(&mut Assembly::new(0, 4, Weather::default()).unwrap());
        let brisk = rounds(&mut Assembly::brisk(0, 4, Weather::default()).unwrap());
        assert!(brisk >= strict, "{brisk} rounds against {strict}");
        assert!(brisk >= 95, "{brisk} rounds in 200 ticks");
    }

    #[test]
    fn power_loss_takes_the_blocks_that_came_after_a_members_last() {
        let mut assembly = Assembly::new(0, 4, Weather::default()).unwrap();
        let (one, other) = (NodeId::new(1), NodeId::new(4));
        // Nothing came yet.
        assert_eq!(assembly.power_loss(one), Ok(0));
        // Two members alone make a block of round 2 from the first
        // blocks of all four, and none of round 3: what came after its
        // block of round 2, the other's among it, is not on its disk.
        assembly.isolate(NodeId::new(2));
        assembly.isolate(NodeId::new(3));
        assembly.run(10).unwrap();
        assert_eq!(assembly.round(one), Some(Round::new(2)));
        assert_eq!(assembly.power_loss(one), Ok(2));
        assert_eq!(assembly.power_loss(one), Ok(0));
        // It is sent the block again, and keeps to its own of round 2.
        assembly.run(10).unwrap();
        assert_eq!(assembly.round(one), Some(Round::new(2)));
        assert_eq!(assembly.power_loss(other), Ok(2));
        assert_eq!(assembly.doubled(one), 0);
    }

    #[test]
    fn the_others_wait_for_a_silent_leader_no_longer_than_their_timers_run() {
        let mut assembly = Assembly::new(0, 4, Weather::default()).unwrap();
        assembly.isolate(NodeId::new(3));
        assembly.run(200).unwrap();
        // Nine rounds of twelve take a tick each, and the three that it
        // leads the ticks of the timer besides: four, eight and sixteen.
        let decided = commits(&assembly);
        assert!(decided >= 40, "{decided} blocks committed in 200 ticks");
        // The silent member's slots are skipped, one in four.
        let slots = assembly.decided().len();
        assert!(slots > decided);
        // It has decided nothing, and the others all there is.
        assert_eq!(assembly.given(NodeId::new(3)), Some(0));
        let most = (1..=4).filter_map(|member| assembly.given(NodeId::new(member)));
        assert_eq!(most.max(), Some(slots));
        assert_eq!(
            assembly.given(NodeId::new(4)).map(|given| given > 40),
            Some(true)
        );
    }

    #[test]
    fn the_next_epoch_does_not_wait_for_the_member_that_was_silent() {
        let silent = NodeId::new(3);
        let mut assembly = Assembly::new(0, 4, Weather::default()).unwrap();
        assembly.isolate(silent);
        assembly.run(200).unwrap();
        let mut scores = Scores::default();
        for subdag in &assembly.committed() {
            scores.count(subdag);
        }
        // The silent member voted for no leader block, and the others
        // for many.
        assert_eq!(scores.of(silent), 0);
        for member in [1, 2, 4] {
            let votes = scores.of(NodeId::new(member));
            assert!(votes > 20, "member {member} scores {votes}");
        }
        // The epoch after has the other three lead, and commits the
        // block of every slot though the member is silent still: no
        // round waits for a timer.
        let mut next = Assembly::led_after(0, 4, Weather::default(), &scores).unwrap();
        next.isolate(silent);
        next.run(200).unwrap();
        assert_eq!(commits(&next), next.decided().len());
        assert!(
            commits(&next).saturating_mul(2) > commits(&assembly).saturating_mul(3),
            "{} blocks committed after {}",
            commits(&next),
            commits(&assembly)
        );
    }
}
