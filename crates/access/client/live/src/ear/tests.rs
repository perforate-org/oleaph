use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use futures_util::future::join_all;
use oleaph_client::{Applied, Changes, Voice};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, Version};
use oleaph_watches::{Heard, Number, Reign, Word};
use parking_lot::Mutex;
use tokio::sync::Notify;

use super::{Bell, Ear, MOST_LOOKS, PATIENCE, Question, Standing};

const ONE: Reign = Reign::new(1);
const TWO: Reign = Reign::new(2);
const FIRST: Number = Number::new(1);

fn at(millis: u64) -> Deadline {
    Deadline::from_millis(millis)
}

fn changes(words: &[(Number, u64)], heard: u64, quiet: u64) -> Changes {
    let words = words.iter();
    let words = words.map(|(number, moment)| Word::new(*number, at(*moment)));
    Changes::new(words.collect(), Heard::new(heard), at(quiet))
}

/// An ear that expects `FIRST`, read as of 10, and who is woken by it.
fn ear() -> (Ear, Arc<Notify>) {
    let ear = Ear::new((ShardId::FIRST, Voice::Leader), at(0));
    let (bell, listener) = (Arc::new(Bell::default()), Arc::default());
    bell.add(&listener);
    ear.expect(FIRST, at(10), &bell);
    (ear, listener)
}

fn ask(ear: &Ear) -> Question<'_> {
    ear.ask(9)
}

/// What `ear` has the leader give up next, which it hears.
fn left(ear: &Ear) -> Vec<Number> {
    let question = ask(ear);
    let left = question.left.clone();
    question.answered(ONE, &changes(&[], 0, 0));
    left
}

fn is_woken(listener: &Notify) -> bool {
    listener.notified().now_or_never().is_some()
}

/// The leader of `reign` answers the next question with `changes`.
fn tell(ear: &Ear, reign: Reign, changes: &Changes) {
    ask(ear).answered(reign, changes);
}

#[test]
fn what_is_watched_stands_until_a_word_of_it() {
    let (ear, listener) = ear();
    assert_eq!(ear.standing(FIRST, at(10)), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(11)), Standing::Unheard);
    ear.placed(FIRST, ONE);
    tell(&ear, ONE, &changes(&[], 0, 20));
    assert_eq!(ear.standing(FIRST, at(20)), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(21)), Standing::Unheard);
    assert_eq!((ear.end(FIRST), ear.through(FIRST)), (None, at(20)));
    assert!(!is_woken(&listener));
    tell(&ear, ONE, &changes(&[(FIRST, 25)], 1, 40));
    assert_eq!(ear.standing(FIRST, at(25).before()), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(25)), Standing::Over);
    assert_eq!(ear.end(FIRST), Some(at(25)));
    assert_eq!(ear.through(FIRST), at(25).before());
    assert!(is_woken(&listener));
    assert_eq!(ask(&ear).heard, (ONE, Heard::new(1)));
    assert_eq!(left(&ear), []);
    ear.leave(FIRST);
    assert_eq!(ask(&ear).left, [FIRST], "it did not answer");
    assert_eq!(left(&ear), [FIRST]);
    assert_eq!(left(&ear), [], "told once");
}

#[test]
fn a_word_may_come_before_the_answer_it_is_of() {
    let (ear, _listener) = ear();
    tell(&ear, ONE, &changes(&[(FIRST, 15)], 1, 20));
    ear.placed(FIRST, ONE);
    assert_eq!(ear.standing(FIRST, at(14)), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(15)), Standing::Over);
}

#[test]
fn what_another_leader_watched_is_over() {
    let (ear, listener) = ear();
    ear.placed(FIRST, ONE);
    tell(&ear, ONE, &changes(&[], 0, 20));
    tell(&ear, TWO, &changes(&[], 0, 30));
    assert_eq!(ear.standing(FIRST, at(20)), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(30)), Standing::Over);
    assert!(is_woken(&listener));
}

#[test]
fn what_a_newer_leader_watches_waits_for_its_word() {
    let (ear, _listener) = ear();
    let old = ask(&ear);
    old.answered(ONE, &changes(&[], 0, 20));
    // Asked before the second leader said that it watches.
    let late = ask(&ear);
    ear.placed(FIRST, TWO);
    late.answered(ONE, &changes(&[], 0, 30));
    assert_eq!(ear.standing(FIRST, at(30)), Standing::Unheard);
    let next = ask(&ear);
    next.answered(TWO, &changes(&[], 0, 40));
    assert_eq!(ear.standing(FIRST, at(40)), Standing::Stands);
}

#[test]
fn what_a_leader_watched_that_is_gone_since_is_over() {
    let (ear, listener) = ear();
    tell(&ear, TWO, &changes(&[], 0, 20));
    ear.placed(FIRST, ONE);
    tell(&ear, TWO, &changes(&[], 0, 30));
    assert_eq!(ear.standing(FIRST, at(10)), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(11)), Standing::Over);
    assert!(is_woken(&listener));
}

#[test]
fn a_late_answer_of_a_former_leader_is_nothing() {
    let (ear, _listener) = ear();
    let first = ask(&ear);
    let second = ask(&ear);
    ear.placed(FIRST, TWO);
    second.answered(TWO, &changes(&[], 0, 20));
    first.answered(ONE, &changes(&[(FIRST, 12)], 1, 90));
    assert_eq!(ear.quiet(), at(20));
    assert_eq!(ear.standing(FIRST, at(20)), Standing::Stands);
}

#[test]
fn what_a_silent_leader_watched_is_over_in_the_end() {
    let (ear, listener) = ear();
    ear.placed(FIRST, ONE);
    tell(&ear, ONE, &changes(&[], 0, 20));
    ear.missed(at(100));
    let end = at(100).after(PATIENCE);
    ear.missed(end.before());
    assert_eq!(ear.standing(FIRST, at(100)), Standing::Unheard);
    assert!(!is_woken(&listener));
    ear.missed(end);
    assert_eq!(ear.standing(FIRST, at(20)), Standing::Stands);
    assert_eq!(ear.standing(FIRST, at(100)), Standing::Over);
    assert!(is_woken(&listener));
}

#[test]
fn an_ear_is_idle_once_nothing_is_watched_for_long() {
    let (ear, _listener) = ear();
    let long = Duration::from_millis(50);
    assert!(!ear.is_idle(long, at(500)), "it may be watched yet");
    ear.placed(FIRST, ONE);
    assert!(!ear.is_idle(long, at(1000)));
    ear.leave(FIRST);
    assert!(!ear.is_idle(long, at(1049)));
    assert!(ear.is_idle(long, at(1050)));
}

#[test]
fn a_bell_forgets_the_listeners_that_are_gone() {
    let bell = Bell::default();
    let (one, two) = (Arc::default(), Arc::default());
    bell.add(&one);
    bell.add(&two);
    assert_eq!(bell.0.lock().len(), 2);
    drop(one);
    let three = Arc::default();
    bell.add(&three);
    assert_eq!(bell.0.lock().len(), 2);
    bell.ring();
    assert!(is_woken(&two) && is_woken(&three));
}

/// Whether `FIRST` remains on a shard at `floor`, as the leader answers with each of
/// `answers` in turn, and then no more; and what it was asked with.
fn remains(ear: &Ear, floor: u64, answers: &[(Reign, Changes)]) -> (bool, Vec<Option<Deadline>>) {
    let asked = Mutex::new(Vec::new());
    let asks = |past| {
        let mut asked = asked.lock();
        let answer = answers.get(asked.len());
        asked.push(past);
        if let Some((reign, changes)) = answer {
            tell(ear, *reign, changes);
        }
        std::future::ready(answer.is_some())
    };
    let remaining = ear.remains((FIRST, Version::new(floor)), asks);
    let remains = remaining.now_or_never().unwrap();
    (remains, asked.into_inner())
}

/// That nothing changed, once so much `applied`.
fn nothing(applied: Applied) -> (Reign, Changes) {
    (ONE, changes(&[], 0, 0).once(applied))
}

const fn through(version: u64) -> Applied {
    Applied::Through(Version::new(version))
}

#[test]
fn it_remains_once_the_leader_says_so_when_asked() {
    let (ear, _listener) = ear();
    let (is_kept, asked) = remains(&ear, 0, &[nothing(through(1))]);
    assert_eq!(
        (is_kept, asked),
        (false, vec![]),
        "nobody watches it so far"
    );
    ear.placed(FIRST, ONE);
    // What it said before does not count.
    tell(&ear, ONE, &nothing(through(9)).1);
    assert_eq!(remains(&ear, 0, &[]), (false, vec![None]));
    assert_eq!(remains(&ear, 7, &[nothing(through(7))]), (true, vec![None]));
    let behind = remains(&ear, 7, &[nothing(through(6))]);
    assert_eq!(behind, (false, vec![None]), "it knows less than was seen");
    let other = (TWO, changes(&[], 0, 0));
    assert_eq!(remains(&ear, 0, &[other]), (false, vec![None]));
}

#[test]
fn it_does_not_remain_once_there_is_a_word_of_it() {
    let (ear, _listener) = ear();
    ear.placed(FIRST, ONE);
    let word = (ONE, changes(&[(FIRST, 90)], 1, 0));
    assert_eq!(remains(&ear, 0, &[word]), (false, vec![None]));
    assert_eq!(remains(&ear, 0, &[]), (false, vec![]), "nobody is asked");
}

#[test]
fn it_remains_once_what_began_before_ended() {
    let (ear, _listener) = ear();
    ear.placed(FIRST, ONE);
    let open = || nothing(Applied::Open(at(5)));
    let told = remains(&ear, 0, &[open(), open(), nothing(through(1))]);
    assert_eq!(told, (true, vec![None, Some(at(5)), Some(at(5))]));
    let never = vec![open(); 2 * MOST_LOOKS];
    let (is_kept, asked) = remains(&ear, 0, &never);
    assert_eq!((is_kept, asked.len()), (false, MOST_LOOKS));
}

#[test]
fn those_who_ask_while_another_does_share_the_next_answer() {
    let (ear, _listener) = ear();
    ear.placed(FIRST, ONE);
    let (asked, answers) = (Mutex::new(0), Notify::new());
    let asks = |_past| {
        let question = ask(&ear);
        *asked.lock() += 1;
        let answered = answers.notified();
        async move {
            answered.await;
            question.answered(ONE, &nothing(through(1)).1);
            true
        }
    };
    let looks = (0..50).map(|_| ear.remains((FIRST, Version::ZERO), asks));
    let mut all = std::pin::pin!(join_all(looks));
    assert!(all.as_mut().now_or_never().is_none());
    assert_eq!(*asked.lock(), 1);
    // The others came once that was asked, so it does not do for them.
    answers.notify_one();
    assert!(all.as_mut().now_or_never().is_none());
    assert_eq!(*asked.lock(), 2);
    answers.notify_one();
    assert_eq!(all.now_or_never(), Some(vec![true; 50]));
    assert_eq!(*asked.lock(), 2);
}
