use std::collections::{BTreeMap, VecDeque};
use std::fmt::Display;
use std::sync::Arc;

use oleaph_storage::{Deadline, Version};
use proptest::collection::vec;
use proptest::prelude::*;

use super::{Look, MOST_BYTES, MOST_RESULT, Made, Name, Origin, Other, Results};
use crate::index::{Lookers, WatchId};
use crate::reads::Reads;
use crate::recent::Touch;
use crate::room::SHARE;
use crate::watches::{Keeping, PATIENCE, Watches};

fn at(millis: u64) -> Deadline {
    Deadline::from_millis(millis)
}

fn name(owner: &str, question: impl Display) -> Name {
    Name::new(owner.as_bytes(), format!("{question}").into_bytes())
}

/// `result`, made on `version` at the moment of that number.
fn made(result: &[u8], version: u64) -> Made {
    Made::new(result.into(), (Version::new(version), at(version)), 1000)
}

/// What is made from `keys` alone.
fn of(keys: &[&str]) -> Origin {
    let mut reads = Reads::default();
    for key in keys {
        reads.key(key.as_bytes());
    }
    Origin::new(reads, Vec::new())
}

fn write(watches: &Watches, version: u64, keys: &[&str]) {
    if let Some(mut noting) = watches.noting(Version::new(version)) {
        for key in keys {
            noting.key(key.as_bytes());
        }
        noting.done(at(version));
    }
}

/// What there is of `name` for one that sees `version` at the moment `now`.
fn seen(watches: &Watches, name: &Name, (version, now): (u64, u64)) -> Option<Arc<[u8]>> {
    match watches.look(name, (Version::new(version), at(now)), None) {
        Look::Stands(made) => Some(made.into_result()),
        Look::First(_) | Look::Gone => None,
    }
}

fn found(watches: &Watches, name: &Name, version: u64) -> Option<Arc<[u8]>> {
    seen(watches, name, (version, version))
}

#[test]
fn a_result_goes_with_the_first_change_to_what_it_was_made_from() {
    let watches = Watches::default();
    let one = name("app", 1);
    assert_eq!(found(&watches, &one, 1), None);
    let kept = watches.keep((one.clone(), made(b"r", 1)), of(&["a", "b"]).into());
    assert_eq!(kept, Keeping::Kept);
    write(&watches, 2, &["c"]);
    assert_eq!(found(&watches, &one, 2).as_deref(), Some(&b"r"[..]));
    assert_eq!(found(&watches, &name("other", 1), 2), None, "another's");
    write(&watches, 3, &["b"]);
    assert_eq!(found(&watches, &one, 3), None);
    assert_eq!(
        watches.keep((one.clone(), made(b"s", 3)), of(&["a"]).into()),
        Keeping::Kept
    );
    watches.lose();
    assert_eq!(found(&watches, &one, 3), None, "the state became another");
}

#[test]
fn what_changed_while_it_was_made_is_not_kept() {
    let watches = Watches::default();
    let one = name("app", 1);
    let keep = |version| watches.keep((one.clone(), made(b"r", version)), of(&["a"]).into());
    write(&watches, 2, &["b"]);
    assert_eq!(keep(1), Keeping::Changed, "nobody noted what 2 changed");
    assert_eq!(found(&watches, &one, 2), None);
    write(&watches, 3, &["b"]);
    write(&watches, 4, &["a"]);
    write(&watches, 5, &["b"]);
    assert_eq!(keep(3), Keeping::Changed);
    assert_eq!(keep(4), Keeping::Kept);
}

#[test]
fn changes_are_noted_for_a_while_after_one_was_asked_for() {
    let watches = Watches::default();
    assert!(watches.noting(Version::new(1)).is_none(), "nobody asked");
    assert_eq!(found(&watches, &name("app", 1), 0), None);
    let patience = u64::try_from(PATIENCE.as_millis()).unwrap();
    let note = |version, millis| {
        let noting = watches.noting(Version::new(version));
        noting.map(|noting| noting.done(at(millis))).is_some()
    };
    assert!(note(1, patience - 1));
    assert!(note(2, patience + 1), "the last one");
    assert!(!note(3, patience + 2));
}

#[test]
fn a_result_is_for_those_who_see_what_it_was_made_from() {
    let watches = Watches::default();
    let one = name("app", 1);
    let result = Made::new(b"r"[..].into(), (Version::new(5), at(50)), 1).until(Some(at(60)));
    assert_eq!(
        watches.keep((one.clone(), result), of(&["a"]).into()),
        Keeping::Kept
    );
    let is_found = |version, now| seen(&watches, &one, (version, now)).is_some();
    assert!(is_found(5, 50));
    assert!(is_found(6, 59));
    assert!(!is_found(4, 50), "it does not see version 5");
    assert!(!is_found(5, 49), "it began before");
    assert!(!is_found(5, 61), "one of the values is gone");
}

#[test]
fn the_later_of_two_results_stays() {
    let watches = Watches::default();
    let one = name("app", 1);
    let keep = |result: &[u8], version, key: &str| {
        let made = made(result, version);
        watches.keep((one.clone(), made), of(&[key]).into())
    };
    assert_eq!(found(&watches, &one, 0), None);
    write(&watches, 1, &[]);
    write(&watches, 2, &[]);
    assert_eq!(keep(b"new", 2, "a"), Keeping::Kept);
    assert_eq!(keep(b"old", 1, "b"), Keeping::Kept);
    assert_eq!(found(&watches, &one, 2).as_deref(), Some(&b"new"[..]));
    write(&watches, 3, &["b"]);
    assert_eq!(found(&watches, &one, 3).as_deref(), Some(&b"new"[..]));
}

#[test]
fn one_that_is_too_large_is_not_kept() {
    let watches = Watches::default();
    let one = name("app", 1);
    let room = Results::room(&one, &made(b"", 1), &of(&["a"])).unwrap();
    let keep = |size: usize| {
        let made = made(&vec![0; size], 1);
        watches.keep((one.clone(), made), of(&["a"]).into())
    };
    assert_eq!(keep(MOST_RESULT - room + 1), Keeping::TooLarge);
    assert_eq!(keep(MOST_RESULT - room), Keeping::Kept);
}

#[test]
fn what_a_result_was_made_from_takes_room_too() {
    let other = |question: &str| Other::new(question.as_bytes().into(), &made(b"r", 1));
    let room = |others: Vec<Other>| Origin::new(Reads::default(), others).room();
    let (none, short) = (room(Vec::new()), room(vec![other("q")]));
    let long = room(vec![other("question")]);
    assert!(short > none + 1, "{short} past {none}");
    assert_eq!(long, short + 7);
    assert_eq!(
        room(vec![other("q"), other("question")]),
        short + long - none
    );
    assert!(of(&["a"]).room() > none + 1);
}

#[test]
fn a_change_finds_no_result_that_left() {
    let (one, another) = (WatchId::new(1), WatchId::new(2));
    let origin = of(&["a", "b"]);
    let mut lookers = Lookers::default();
    origin.enter(one, &mut lookers);
    origin.enter(another, &mut lookers);
    origin.leave(one, &mut lookers);
    let mut found = Vec::new();
    lookers.at(&Touch::Key(b"a"[..].into()), &mut found);
    assert_eq!(found, [another]);
}

#[test]
fn a_change_is_noted_for_as_long_as_a_result_is_kept() {
    let watches = Watches::default();
    let one = name("app", 1);
    let _none = found(&watches, &one, 1);
    let _kept = watches.keep((one.clone(), made(b"r", 1)), of(&["a"]).into());
    let late = at(u64::try_from(PATIENCE.as_millis()).unwrap()).after(PATIENCE);
    for version in [2, 3] {
        let noting = watches.noting(Version::new(version)).unwrap();
        noting.done(late);
    }
    assert!(found(&watches, &one, 3).is_some());
}

#[test]
fn a_result_takes_the_room_of_its_name_and_of_no_former_one() {
    let room = |name: &Name| Results::room(name, &made(b"r", 1), &of(&["a"])).unwrap();
    let one = name("app", 1);
    assert_eq!(room(&name("app", 1234)), room(&one) + 3);
    assert_eq!(room(&name("appendix", 1)), room(&one) + 5);
    let watches = Watches::default();
    let _none = found(&watches, &one, 1);
    for version in [1, 2] {
        write(&watches, version, &[]);
        let keeping = (one.clone(), made(b"r", version));
        assert_eq!(watches.keep(keeping, of(&["a"]).into()), Keeping::Kept);
        assert_eq!(watches.taken(), room(&one));
    }
}

#[test]
fn an_owner_goes_by_its_share_and_with_its_last_result() {
    let share = MOST_BYTES.div_euclid(SHARE);
    let mut results = Results::default();
    let mut keep = |id, owner, size, cost| {
        let made = Made::new(b"r"[..].into(), (Version::new(1), at(1)), cost);
        let id = WatchId::new(id);
        results.keep(id, (name(owner, 1), made), Arc::default(), size);
        id
    };
    let dear = keep(1, "app", share - 10, u64::MAX);
    let cheap = keep(2, "other", share + 1, 1);
    let another = name("app", 2);
    assert_eq!(results.crowded(&another, 9), None);
    assert_eq!(results.crowded(&another, 10), Some(cheap));
    assert_eq!(results.crowded(&another, 11), Some(dear));
    assert!(results.let_go(dear).is_some());
    assert_eq!(results.0.owners(), 1);
}

/// Asks for `one`, or has it kept if there is none: whether there was one.
fn ask(watches: &Watches, one: &Name, size: usize, cost: u64) -> bool {
    let version = Version::new(1);
    if found(watches, one, 1).is_some() {
        return true;
    }
    let made = Made::new(vec![0; size].into(), (version, at(1)), cost);
    assert_eq!(
        watches.keep((one.clone(), made), of(&["a"]).into()),
        Keeping::Kept
    );
    false
}

/// As many results of half a megabyte as there is room for, and four more.
const MANY: usize = MOST_BYTES.div_euclid(524_288) + 4;

#[test]
fn what_is_dear_small_or_often_asked_for_stays() {
    let watches = Watches::default();
    let half = 500_000;
    let [dear, small, often, cheap] = [1, 2, 3, 4].map(|at| name("app", format!("kept {at}")));
    let ask_all = || {
        [
            (&dear, half, 9_000),
            (&small, 55_000, 1_000),
            (&often, half, 1_000),
            (&cheap, half, 900),
        ]
        .map(|(one, size, cost)| ask(&watches, one, size, cost))
    };
    assert_eq!(ask_all(), [false; 4]);
    for _ in 0..8 {
        assert!(ask(&watches, &often, half, 1_000));
    }
    for at in 0..MANY {
        let _new = ask(&watches, &name("app", at), half, 1_000);
    }
    assert_eq!(ask_all(), [true, true, true, false]);
}

#[test]
fn what_nobody_asks_for_any_more_goes_in_the_end() {
    let watches = Watches::default();
    let dear = name("app", "dear");
    assert!(!ask(&watches, &dear, 500_000, 3_000));
    for at in 0..MANY * 5 {
        let _new = ask(&watches, &name("app", at), 500_000, 1_000);
    }
    assert!(!ask(&watches, &dear, 500_000, 3_000));
}

#[test]
fn one_owner_leaves_room_to_the_others() {
    let watches = Watches::default();
    let quiet: Vec<Name> = (0..9).map(|at| name("quiet", at)).collect();
    for one in &quiet {
        let _new = ask(&watches, one, 500_000, 1);
    }
    for at in 0..MANY * 2 {
        let _new = ask(&watches, &name("loud", at), 500_000, 1_000_000);
    }
    assert!(quiet.iter().all(|one| ask(&watches, one, 500_000, 1)));
    let taken = watches.taken();
    assert!(
        (MOST_BYTES - MOST_RESULT..=MOST_BYTES).contains(&taken),
        "{taken}"
    );
}

/// What a shard has by its keys: the version that wrote each last.
type Data = BTreeMap<u8, u64>;

/// Calls and changes of a shard, one after another.
#[derive(Debug, Clone)]
enum Step {
    /// A command writes these keys.
    Write(Vec<u8>),
    /// The state becomes another, in which these keys are others.
    Replace(Vec<u8>),
    /// A call that asks this question gets its copy of the state.
    See(u8),
    /// The call that has waited longest for that asks for the result.
    Ask,
    /// The one that began last to work one out has it.
    End,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => vec(0_u8..5, 0..3).prop_map(Step::Write),
        1 => vec(0_u8..5, 0..3).prop_map(Step::Replace),
        4 => (0_u8..4).prop_map(Step::See),
        4 => Just(Step::Ask),
        4 => Just(Step::End),
    ]
}

/// What a call of the model sees.
#[derive(Debug)]
struct Seen {
    question: u8,
    version: u64,
    /// The keys that the question reads.
    keys: [u8; 2],
    /// What the question comes to.
    answer: Vec<u8>,
}

impl Seen {
    fn new(question: u8, version: u64, data: &Data) -> Self {
        let keys = [question, question.saturating_add(1)];
        let answer = format!("{:?}", keys.map(|key| data.get(&key)));
        Self {
            question,
            version,
            keys,
            answer: answer.into_bytes(),
        }
    }

    /// The result that is kept for it.
    fn found(&self, watches: &Watches) -> Option<Arc<[u8]>> {
        found(watches, &name("app", self.question), self.version)
    }

    /// Has what it came to kept.
    fn keep(&self, watches: &Watches) {
        let mut reads = Reads::default();
        for key in self.keys {
            reads.key(&[key]);
        }
        let origin = Origin::new(reads, Vec::new());
        let made = made(&self.answer, self.version);
        let _kept = watches.keep((name("app", self.question), made), origin.into());
    }
}

proptest! {
    /// Whoever finds a result finds what working it out comes to, however
    /// writes and those who work results out interleave.
    #[test]
    fn what_is_found_is_what_it_would_come_to(steps in vec(step(), 0..80)) {
        let watches = Watches::default();
        let mut data = Data::new();
        let mut newest = 0_u64;
        let (mut seeing, mut working) = (VecDeque::new(), Vec::new());
        for step in steps {
            match step {
                Step::Write(keys) => {
                    newest = newest.saturating_add(1);
                    data.extend(keys.iter().map(|key| (*key, newest)));
                    if let Some(mut noting) = watches.noting(Version::new(newest)) {
                        for key in keys {
                            noting.key(&[key]);
                        }
                        noting.done(at(newest));
                    }
                }
                Step::Replace(keys) => {
                    newest = newest.saturating_add(1);
                    data.extend(keys.iter().map(|key| (*key, newest)));
                    watches.lose();
                }
                Step::See(question) => seeing.push_back(Seen::new(question, newest, &data)),
                Step::Ask => {
                    if let Some(seen) = seeing.pop_front() {
                        match seen.found(&watches) {
                            Some(found) => prop_assert_eq!(&*found, seen.answer),
                            None => working.push(seen),
                        }
                    }
                }
                Step::End => {
                    if let Some(seen) = working.pop() {
                        seen.keep(&watches);
                    }
                }
            }
        }
        for question in 0..4 {
            let seen = Seen::new(question, newest, &data);
            if let Some(found) = seen.found(&watches) {
                prop_assert_eq!(&*found, seen.answer);
            }
        }
    }
}
