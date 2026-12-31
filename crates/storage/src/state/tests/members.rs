//! Scripts on the members of a set and of a list, which a state finds down
//! its tally.

use std::collections::BTreeMap;

use super::{Sure as _, state};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::script::{Act, Edit, Members, Op, Script, Side, When};
use crate::command::txn::KvOp;
use crate::lifetime::Lifetime;
use crate::outcome::Outcome;
use crate::version::Version;

/// A pick finds its members down the state's tally as a map of the same
/// keys finds them by walking.
#[test]
fn a_pick_draws_the_same_members_from_a_state_as_from_a_map() {
    let members = Members::new("s");
    let adds = (0..40_u32).fold(Script::new(), |script, name| {
        script.then(Op::Member {
            member: members.member(format!("m{name:02}").as_bytes()),
            act: Act::Put {
                value: Vec::new(),
                when: When::Always,
            },
        })
    });
    let mut map: BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)> = BTreeMap::new();
    let Ok(ran) = adds.run(Deadline::ZERO, &mut map);
    let (batch, _) = ran.unwrap();
    for op in batch.into_ops() {
        if let KvOp::Put {
            key,
            value,
            lifetime,
        } = op
        {
            let _old = map.insert(key, (value, lifetime));
        }
    }
    for seed in 0..8_u64 {
        let mut state = state();
        let _added = state.apply(Version::new(3), Command::Script(adds.clone()));
        let pick = Script::new().then(Op::Pick {
            members: members.clone(),
            seed,
            count: 3,
        });
        let Ok(ran) = pick.run(Deadline::ZERO, &mut map.clone());
        let (_, expected) = ran.unwrap();
        assert_eq!(
            state.apply(Version::new(4), Command::Script(pick)).sure(),
            Outcome::Ran {
                at: Version::new(4),
                answers: expected,
            },
            "seed {seed}"
        );
    }
}

/// Pushes and pops find a list's ends down the state's tally as a map
/// of the same keys finds them by walking.
#[test]
fn a_list_pushes_and_pops_on_a_state_as_on_a_map() {
    let list = Members::new("l");
    let push = |side, value: &str| Op::List {
        members: list.clone(),
        edit: Edit::Push {
            side,
            values: vec![value.as_bytes().to_vec()],
            when: When::Always,
        },
    };
    let pop = |side, count| Op::List {
        members: list.clone(),
        edit: Edit::Pop { side, count },
    };
    let scripts = [
        vec![
            push(Side::Back, "a"),
            push(Side::Back, "b"),
            push(Side::Front, "c"),
        ],
        vec![pop(Side::Back, 1), push(Side::Back, "d")],
        vec![
            pop(Side::Front, 2),
            push(Side::Front, "e"),
            pop(Side::Back, 1),
        ],
        vec![push(Side::Back, "f"), pop(Side::Front, 5)],
    ];
    let mut state = state();
    let mut map: BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)> = BTreeMap::new();
    for (at, ops) in (3_u64..).zip(scripts) {
        let script = ops.into_iter().fold(Script::new(), Script::then);
        let Ok(ran) = script.run(Deadline::ZERO, &mut map.clone());
        let (batch, expected) = ran.unwrap();
        for op in batch.into_ops() {
            match op {
                KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => {
                    let _old = map.insert(key, (value, lifetime));
                }
                KvOp::Delete { key } => {
                    let _old = map.remove(&key);
                }
            }
        }
        assert_eq!(
            state
                .apply(Version::new(at), Command::Script(script))
                .sure(),
            Outcome::Ran {
                at: Version::new(at),
                answers: expected,
            },
            "at {at}"
        );
    }
}
