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

use oleaph_bft::dag::{Decision, Round};
use oleaph_consensus::NodeId;
use oleaph_sim::{Assembly, Rng, Weather, each_seed};

const DEFAULT_SEEDS: u64 = 8;
/// How long the committee runs between two faults, in ticks.
const PHASE: u64 = 40;
/// How many faults a run has.
const PHASES: u64 = 12;
/// How long a whole network is given to commit again.
const CALM: u64 = 400;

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

/// A network of the seed: up to three blocks in ten lost, up to five
/// ticks late.
fn weather(rng: &mut Rng) -> Weather {
    Weather::new(rng.between(0, 300), rng.between(0, 5))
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
        2 => assembly.power_loss(member).unwrap(),
        _ => {}
    }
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
        }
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
            commits_on(&mut assembly, seed);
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
            assembly
                .two_faced(NodeId::new(rng.between(1, members)))
                .unwrap();
            commits_on(&mut assembly, seed);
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
                assembly.power_loss(NodeId::new(rng.between(1, 4))).unwrap();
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
            for _ in 0..PHASES {
                fault(&mut assembly, &mut rng, members);
                assembly.run(rng.between(1, PHASE)).unwrap();
            }
            assembly.heal();
            commits_on(&mut assembly, seed);
            assert!(assembly.round(liar).unwrap() > Round::FIRST);
        })
        .unwrap();
    }
}
