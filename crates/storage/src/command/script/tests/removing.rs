//! Which operations only remove, and that what is held never grows by them.

use std::time::Duration;

use super::list::written;
use super::{Living, run_at};
use crate::command::Command;
use crate::command::script::{
    Act, Beat, Bounds, Edit, Ends, Lives, Mark, Members, Op, Renew, Score, Scores, Script, Side,
    Watch, When,
};
use crate::version::Version;

fn script(ops: Vec<Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

/// The bytes of the keys and values of `held`.
fn size(held: &Living) -> usize {
    held.iter()
        .map(|(key, (value, _))| key.len().strict_add(value.len()))
        .sum()
}

fn edit(edit: Edit) -> Op {
    let members = Members::new("list");
    Op::List { members, edit }
}

fn push(count: usize) -> Edit {
    Edit::Push {
        side: Side::Back,
        values: vec![b"v".to_vec(); count],
        when: When::Always,
    }
}

fn act(act: Act) -> Op {
    let member = Members::new("set").member(b"m");
    Op::Member { member, act }
}

fn mark(mark: Mark) -> Op {
    let scored = Scores::new("scores").scored(b"m");
    Op::Score { scored, mark }
}

fn put(key: &str) -> Op {
    Op::Put {
        key: key.into(),
        value: b"1".to_vec(),
        when: When::Always,
        lives: Lives::Ending(Ends::Never),
    }
}

/// Operations that give a value or a lifetime, on keys of each kind.
fn giving() -> Vec<Op> {
    let (by, within) = (1, Bounds::new(0, 9).unwrap());
    let (score, when, beat) = (Score::new(1.0).unwrap(), When::Always, Beat::Any);
    let ends = Ends::After(Duration::from_secs(1));
    let value = b"v".to_vec();
    vec![
        put("key"),
        Op::Add {
            key: b"key".to_vec(),
            by,
            within,
        },
        Op::Append {
            key: b"key".to_vec(),
            value: b"2".to_vec(),
        },
        Op::Expire {
            key: b"key".to_vec(),
            ends,
            when: Renew::Always,
        },
        act(Act::Put {
            value: value.clone(),
            when,
        }),
        mark(Mark::Put { score, when, beat }),
        mark(Mark::Add {
            by: score,
            when,
            beat,
        }),
        Op::ExpireMembers {
            members: Members::new("set"),
            ends,
            when: Renew::Always,
        },
        act(Act::Add { by, within }),
        edit(push(5)),
        edit(Edit::Overwrite {
            index: 0,
            value: value.clone(),
        }),
        edit(Edit::Insert {
            side: Side::Back,
            pivot: value.clone(),
            value,
        }),
        edit(Edit::Move {
            from: Side::Front,
            to: Members::new("list"),
            side: Side::Back,
        }),
    ]
}

/// Operations that read or remove those.
fn removing() -> Vec<Op> {
    let key = || b"key".to_vec();
    vec![
        Op::Get { key: key() },
        Op::Lifetime { key: key() },
        Op::Reap { key: key() },
        act(Act::Get),
        mark(Mark::Get),
        edit(Edit::Pop {
            side: Side::Front,
            count: 1,
        }),
        edit(Edit::Remove {
            count: 1,
            value: b"v".to_vec(),
        }),
        edit(Edit::Trim { start: 1, stop: 1 }),
        act(Act::Take),
        mark(Mark::Take),
        Op::Take { key: key() },
        Op::Refuse { key: key() },
        Op::Pick {
            members: Members::new("list"),
            seed: 1,
            count: 1,
        },
        Op::Clear {
            members: Members::new("list"),
        },
    ]
}

#[test]
fn what_gives_a_value_or_a_lifetime_does_not_only_remove() {
    for op in giving() {
        assert!(
            !Command::Script(script(vec![op.clone()])).only_removes(),
            "{op:?}"
        );
    }
}

#[test]
fn nothing_grows_by_what_only_removes() {
    let first = giving().into_iter().filter(|op| {
        // A set's member holds no number.
        !matches!(
            op,
            Op::Member {
                act: Act::Add { .. },
                ..
            }
        )
    });
    let (given, _) = run_at(&script(first.collect()), &Living::new(), 0).unwrap();
    let mut held = written(&Living::new(), given);
    for op in removing() {
        let one = script(vec![op.clone()]);
        let (batch, _) = run_at(&one, &held, 0).unwrap();
        assert!(Command::Script(one).only_removes(), "{op:?}");
        let after = written(&held, batch);
        assert!(size(&after) <= size(&held), "{op:?}");
        held = after;
    }
    assert!(held.is_empty(), "{held:?}");
    let both = [removing(), giving()].concat();
    assert!(!Command::Script(script(both)).only_removes(), "one gives");
}

#[test]
fn a_script_only_reaps_that_does_nothing_else_and_waits_on_nothing() {
    let reaps = |count| script(vec![Op::Reap { key: vec![7] }; count]);
    assert!(reaps(1).only_reaps() && reaps(2).only_reaps());
    assert!(!reaps(0).only_reaps(), "nothing");
    assert!(!reaps(1).get("a").only_reaps(), "a read");
    let watch = Watch::new(Version::new(1), [vec![8]]);
    assert!(!reaps(1).watching(watch).only_reaps(), "another key");
}
