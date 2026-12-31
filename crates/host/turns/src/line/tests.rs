use proptest::prelude::*;

use super::{Grant, Line, Ticket};
use crate::{Room, Sender, Whose};

/// A line for `pieces`, in which those who wait are known by a word.
fn line(pieces: usize) -> Line<&'static str> {
    Line::new(Room::new(pieces, 0))
}

const ONE: Room = Room::new(1, 0);

fn of(party: &str) -> Whose {
    Whose::of(party)
}

fn from(party: &str, sender: u64) -> Whose {
    of(party).from(Some(Sender::new(sender)))
}

/// All that have their turns now.
fn turns<T>(line: &mut Line<T>) -> Vec<(Grant, T)> {
    std::iter::from_fn(|| line.next()).collect()
}

fn words(turns: &[(Grant, &'static str)]) -> Vec<&'static str> {
    turns.iter().map(|(_, word)| *word).collect()
}

/// How many of the next `count` turns, had one after another for as long as
/// `took` says, each word gets.
fn shares(
    line: &mut Line<&'static str>,
    count: usize,
    took: impl Fn(&str) -> u64,
) -> Vec<&'static str> {
    let mut had = Vec::new();
    for _ in 0..count {
        let (grant, word) = line.next().unwrap();
        line.end(&grant, took(word));
        had.push(word);
    }
    had
}

fn count(had: &[&str], word: &str) -> usize {
    had.iter().filter(|had| **had == word).count()
}

//= docs/protection.md#calls-of-apps
//# **Apps take turns.** However many wait at one app, a call of another
//# comes next as soon as there is room.
#[test]
fn a_crowd_at_one_does_not_keep_another_waiting() {
    let mut line = line(1);
    for _ in 0..1000 {
        let _crowd = line.wait(of("crowded"), ONE, "crowd");
    }
    let (first, _) = line.next().unwrap();
    let _calm = line.wait(of("calm"), ONE, "calm");
    line.end(&first, 10);
    assert_eq!(words(&turns(&mut line)), ["calm"]);
}

//= docs/protection.md#calls-of-apps
//# **So do those who ask one app, by where they come from**
#[test]
fn a_crowd_from_one_place_does_not_keep_those_from_others_waiting() {
    let mut line = line(1);
    for _ in 0..1000 {
        let _crowd = line.wait(from("app", 1), ONE, "crowd");
    }
    let (first, _) = line.next().unwrap();
    let _other = line.wait(from("app", 2), ONE, "other");
    line.end(&first, 10);
    assert_eq!(words(&turns(&mut line)), ["other"]);
}

//= docs/protection.md#calls-of-apps
//# **What counts is how long the calls took, not how many they were.**
#[test]
fn turns_are_shared_by_how_long_they_took() {
    let mut line = line(1);
    for _ in 0..100 {
        let _long = line.wait(of("long"), ONE, "long");
        let _short = line.wait(of("short"), ONE, "short");
    }
    let had = shares(&mut line, 44, |word| if word == "long" { 100 } else { 10 });
    let long = count(&had, "long");
    assert!((3..=5).contains(&long), "{long} of 44");
}

#[test]
fn whoever_was_away_does_not_make_up_for_it() {
    let mut line = line(1);
    for _ in 0..300 {
        let _busy = line.wait(of("busy"), ONE, "busy");
    }
    let _all = shares(&mut line, 100, |_| 10);
    for _ in 0..100 {
        let _back = line.wait(of("back"), ONE, "back");
    }
    let had = shares(&mut line, 20, |_| 10);
    assert!((9..=11).contains(&count(&had, "back")), "{had:?}");
}

#[test]
fn whoever_takes_less_long_than_was_thought_gets_it_back() {
    let mut line = line(1);
    for _ in 0..5 {
        let _a = line.wait(of("a"), ONE, "a");
        let _b = line.wait(of("b"), ONE, "b");
    }
    let slow = shares(&mut line, 1, |_| 1000);
    assert_eq!(slow, ["a"]);
    // The next of `a` are thought to take as long, and take nothing.
    let had = shares(&mut line, 5, |word| if word == "a" { 0 } else { 600 });
    assert_eq!(had, ["b", "b", "a", "a", "a"]);
}

//= docs/protection.md#calls-of-apps
//# **Whoever has much under way leaves room to others.** The calls of one
//# app take two thirds of the room at most, and those of them that come from
//# one address or network three fifths.
#[test]
fn whoever_has_much_under_way_leaves_room() {
    let mut line = line(30);
    let crowd = |all: &mut Line<_>, whose, word| {
        for _ in 0..40 {
            let _waits = all.wait(whose, ONE, word);
        }
        turns(all).len()
    };
    assert_eq!(crowd(&mut line, from("app", 1), "one"), 18, "three fifths");
    assert_eq!(
        crowd(&mut line, from("app", 2), "two"),
        2,
        "two thirds in all"
    );
    assert_eq!(crowd(&mut line, of("other"), "other"), 6, "of the rest");
    let _calm = line.wait(of("calm"), ONE, "calm");
    assert_eq!(words(&turns(&mut line)), ["calm"], "there is still some");
}

#[test]
fn one_that_needs_much_is_not_passed_for_good() {
    let mut line = Line::new(Room::new(8, 100));
    let small = Room::new(1, 30);
    let _first = line.wait(of("a"), small, "a");
    let (first, _) = line.next().unwrap();
    let _large = line.wait(of("large"), Room::new(1, 1000), "large");
    let _small = line.wait(of("b"), small, "b");
    assert_eq!(turns(&mut line), [], "the room is kept");
    line.end(&first, 1);
    let large = turns(&mut line);
    assert_eq!(words(&large), ["large"], "with all there is");
    line.end(&large[0].0, 1);
    assert_eq!(words(&turns(&mut line)), ["b"]);
}

#[test]
fn a_party_that_holds_some_waits_for_more_without_keeping_others() {
    let mut line = Line::new(Room::new(8, 100));
    let _some = line.wait(of("a"), Room::new(1, 60), "a");
    let _held = turns(&mut line);
    let _more = line.wait(of("a"), Room::new(1, 60), "a");
    let _small = line.wait(of("b"), Room::new(1, 10), "b");
    assert_eq!(words(&turns(&mut line)), ["b"]);
}

#[test]
fn whoever_left_has_no_turn() {
    let mut line = line(1);
    let _held = line.wait(of("a"), ONE, "a");
    let (held, _) = line.next().unwrap();
    let left = line.wait(of("b"), ONE, "left");
    let _stays = line.wait(of("b"), ONE, "stays");
    line.leave(left);
    line.leave(left);
    line.end(&held, 1);
    let stays = turns(&mut line);
    assert_eq!(words(&stays), ["stays"]);
    line.end(&stays[0].0, 1);
    assert_eq!(turns(&mut line), []);
}

#[test]
fn those_who_are_always_new_do_not_keep_one_that_comes_again_waiting() {
    let mut line = line(1);
    for _ in 0..50 {
        let _again = line.wait(from("app", 0), ONE, "again");
    }
    let mut had = 0;
    for sender in 1..=100 {
        let _new = line.wait(from("app", sender), ONE, "new");
        let (grant, word) = line.next().unwrap();
        line.end(&grant, 10);
        had += usize::from(word == "again");
    }
    // Those new ones that it came before wait as well, and are more and more.
    assert!((10..=50).contains(&had), "{had} of 100");
}

#[test]
fn those_who_come_and_go_are_forgotten() {
    let mut line = line(4);
    let _slow = line.wait(of("stays"), ONE, "stays");
    let _held = turns(&mut line);
    for sender in 0..10_000 {
        let _one = line.wait(from("app", sender), ONE, "one");
        let _other = line.wait(Whose::of(sender), ONE, "other");
        for (grant, _) in turns(&mut line) {
            line.end(&grant, 5);
        }
    }
    assert!(line.parties.len() < 200, "{}", line.parties.len());
    let (app, _) = of("app").parts();
    let senders = line.parties.waiting_of(app).unwrap().senders.len();
    assert!(senders < 200, "{senders}");
}

/// What is done to a line.
#[derive(Debug, Clone)]
enum Step {
    Wait(u8, u8, usize, usize),
    Leave(usize),
    End(usize, u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..4_u8, 0..3_u8, 1..3_usize, 0..150_usize)
            .prop_map(|(party, from, pieces, bytes)| Step::Wait(party, from, pieces, bytes)),
        1 => (0..50_usize).prop_map(Step::Leave),
        2 => (0..50_usize, 0..100_u64).prop_map(|(which, took)| Step::End(which, took)),
    ]
}

proptest! {
    /// Whatever is done, no more is under way than there is room for, and once
    /// all that runs has ended, everyone who did not leave had one turn.
    #[test]
    fn everyone_gets_one_turn(steps in prop::collection::vec(step(), 0..200)) {
        let most = Room::new(6, 100);
        let mut line = Line::new(most);
        let mut waits: Vec<(Ticket, usize)> = Vec::new();
        let mut runs: Vec<Grant> = Vec::new();
        let (mut came, mut had) = (0, Vec::new());
        let mut left = Vec::new();
        for step in steps {
            match step {
                Step::Wait(party, from, pieces, bytes) => {
                    let whose = Whose::of(party).from(Some(Sender::new(from.into())));
                    waits.push((line.wait(whose, Room::new(pieces, bytes), came), came));
                    came = came.saturating_add(1);
                }
                Step::Leave(which) if which < waits.len() => {
                    let (ticket, number) = waits.swap_remove(which);
                    line.leave(ticket);
                    left.push(number);
                }
                Step::End(which, took) if which < runs.len() => {
                    line.end(&runs.swap_remove(which), took);
                }
                Step::Leave(_) | Step::End(..) => {}
            }
            for (grant, number) in turns(&mut line) {
                waits.retain(|(_, waits)| *waits != number);
                runs.push(grant);
                had.push(number);
            }
            let under_way = runs.iter().fold(Room::default(), |all, grant| all.plus(grant.room));
            prop_assert!(most.minus(under_way).is_some());
            prop_assert_eq!(most.minus(under_way), Some(line.left));
        }
        while let Some(grant) = runs.pop() {
            line.end(&grant, 7);
            for (next, number) in turns(&mut line) {
                runs.push(next);
                had.push(number);
            }
        }
        prop_assert_eq!(line.left, most);
        had.extend(left);
        had.sort_unstable();
        prop_assert_eq!(had, (0..came).collect::<Vec<_>>());
    }
}
