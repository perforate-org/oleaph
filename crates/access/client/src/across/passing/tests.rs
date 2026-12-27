//! Waiting for a transaction that committed, and whose client has yet to
//! tell the second shard.

use futures_util::FutureExt as _;
use oleaph_shard::ShardId;
use oleaph_storage::{End, Span};

use super::{LOOKS, Locked, TRUSTING, locked, pass};
use crate::across::telling::tests::{Late, Runs, SECOND, SPACE, run, write};

fn keys(start: &str, end: &str) -> Span {
    Span::new(start, End::Before(end.into())).unwrap()
}

fn asked(late: &Late, spans: Vec<Span>) -> Vec<Locked> {
    locked(late, SPACE, spans).now_or_never().unwrap()
}

fn named(locked: &[Locked]) -> Vec<(ShardId, &[u8])> {
    let named = locked.iter();
    named.map(|(shard, key, _)| (*shard, &**key)).collect()
}

#[test]
fn each_shard_that_holds_the_keys_names_those_locked() {
    let late = Late::new(Runs::Later);
    assert_eq!(asked(&late, vec![Span::FULL]), [], "none yet");
    let _committed = write(&late);
    let all = asked(&late, vec![Span::FULL]);
    assert_eq!(named(&all), [(SECOND, b"z".as_slice())], "past the first");
    let near = asked(&late, vec![keys("y", "z"), keys("z", "zz")]);
    assert_eq!(named(&near), [(SECOND, b"z".as_slice())]);
    assert_eq!(asked(&late, vec![keys("a", "z")]), [], "no other key");
}

#[test]
fn whoever_waits_goes_on_once_the_shard_is_told() {
    let late = Late::new(Runs::Later);
    let _committed = write(&late);
    let held = asked(&late, vec![Span::FULL]);
    late.on_pause(3, || assert_eq!(run(), 1));
    pass(&*late, SPACE, held).now_or_never().unwrap();
    assert_eq!(late.pauses(), 3);
    assert!(!late.is_locked());
}

#[test]
fn whoever_waits_long_tells_the_shard_itself() {
    let late = Late::new(Runs::Later);
    let _committed = write(&late);
    let held = asked(&late, vec![Span::FULL]);
    pass(&*late, SPACE, held).now_or_never().unwrap();
    assert!(!late.is_locked(), "its coordinator never did");
    assert_eq!(late.pauses(), TRUSTING + 1);
}

#[test]
fn whoever_waits_for_what_stays_goes_on_after_a_while() {
    let late = Late::new(Runs::Later);
    late.prepare_only();
    let held = asked(&late, vec![Span::FULL]);
    assert_eq!(named(&held), [(SECOND, b"z".as_slice())]);
    pass(&*late, SPACE, held).now_or_never().unwrap();
    assert!(late.is_locked(), "it is not decided");
    assert_eq!(late.pauses(), LOOKS);
}
