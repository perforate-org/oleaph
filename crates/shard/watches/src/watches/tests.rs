use std::collections::BTreeMap;
use std::ops::{Bound, RangeInclusive};
use std::sync::Arc;
use std::time::Duration;

use lara_graph::NodeId;
use oleaph_graph::{GlobalVertexId, GraphRead, Spot, Vgp};
use oleaph_storage::{Deadline, Span, Version};
use proptest::collection::vec;
use proptest::prelude::*;

use super::{
    Heard, Holder, MOST_BYTES, Noting, Number, PATIENCE, Placed, Reign, Seen, Watch, Watched,
    Watches, Word,
};
use crate::reads::Reads;
use crate::stretch::Stretch;
use crate::tests::{key, span};

const NODE: Holder = Holder::new(7);

fn at(millis: u64) -> Deadline {
    Deadline::from_millis(millis)
}

/// All up to `version` is seen, which is the newest.
fn newest(version: u64) -> Seen<impl Fn(Version) -> bool> {
    let version = Version::new(version);
    Seen::new(version, version, |_| false)
}

fn of(keys: &[&str]) -> Reads {
    let mut reads = Reads::default();
    for key in keys {
        reads.key(key.as_bytes());
    }
    reads
}

fn write(watches: &Watches, version: u64, keys: &[&str]) {
    if let Some(mut noting) = watches.noting(Version::new(version)) {
        for key in keys {
            noting.key(key.as_bytes());
        }
        noting.done(at(version));
    }
}

fn heard(watches: &Watches, reign: Reign, heard: u64) -> Vec<(u64, u64)> {
    let words = watches.words(NODE, (reign, Heard::new(heard)), at(0));
    assert_eq!(words.reign, reign);
    let words = words.words.into_iter();
    words
        .map(|word| (word.number.get(), word.moment.millis()))
        .collect()
}

/// How many bytes `watches` takes, and how many watches there are.
fn kept(watches: &Watches) -> (usize, usize) {
    let inner = watches.0.lock();
    (inner.size, inner.watches.len())
}

//= docs/live.md#what-it-promises
//# The leaders of the shards that hold them tell the node of the first change
//# to any of it, and the node makes the answer anew.
#[test]
fn a_change_is_told_once_until_it_is_heard() {
    let watches = Watches::default();
    write(&watches, 1, &["a"]);
    let reign = watches.hold(NODE, at(0));
    for (number, keys) in [(1, &["a", "b"][..]), (2, &["b"]), (3, &["c"])] {
        let placed = watches.place((NODE, reign), (Number::new(number), of(keys)), &newest(1));
        assert_eq!(placed, Placed::Watching);
    }
    assert_eq!(heard(&watches, reign, 0), []);
    write(&watches, 2, &["a", "b"]);
    write(&watches, 3, &["a", "b"]);
    let mut words = heard(&watches, reign, 0);
    words.sort_unstable();
    assert_eq!(words, [(1, 2), (2, 2)], "each once, of the first change");
    write(&watches, 4, &["c"]);
    assert_eq!(heard(&watches, reign, 1).len(), 2, "those not heard");
    assert_eq!(heard(&watches, reign, 1).len(), 2, "again");
    assert_eq!(heard(&watches, reign, 3), [], "all are");
    assert_eq!(kept(&watches), (0, 0), "nothing is left");
}

#[test]
fn what_changed_since_it_was_read_is_not_watched() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    write(&watches, 5, &["a"]);
    write(&watches, 6, &["b"]);
    let place = |key: &str, seen: u64, late: u64| {
        let is_seen = |version: Version| version.get() == late;
        let seen = Seen::new(Version::new(seen), Version::new(6), is_seen);
        watches.place((NODE, reign), (Number::new(1), of(&[key])), &seen)
    };
    assert_eq!(place("a", 4, 0), Placed::Changed);
    assert_eq!(place("a", 5, 0), Placed::Watching, "it was seen");
    assert_eq!(place("b", 5, 0), Placed::Changed);
    assert_eq!(place("b", 5, 6), Placed::Watching, "though late");
    assert_eq!(place("c", 4, 0), Placed::Watching, "another key");
    assert_eq!(place("c", 3, 0), Placed::Changed, "who knows");
}

#[test]
fn nothing_applied_since_it_watches_is_no_change() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    let place = |seen: u64| {
        let seen = Seen::new(Version::new(seen), Version::new(6), |_| false);
        watches.place((NODE, reign), (Number::new(1), of(&["a"])), &seen)
    };
    assert_eq!(place(6), Placed::Watching);
    assert_eq!(place(5), Placed::Changed, "one that it did not see");
}

#[test]
fn a_number_used_again_is_the_later_watch() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    for key in ["a", "b"] {
        let placed = watches.place((NODE, reign), (Number::new(1), of(&[key])), &newest(0));
        assert_eq!(placed, Placed::Watching);
    }
    write(&watches, 1, &["a"]);
    assert_eq!(heard(&watches, reign, 0), []);
    write(&watches, 2, &["b"]);
    assert_eq!(heard(&watches, reign, 0), [(1, 2)]);
}

#[test]
fn a_holder_that_is_silent_is_forgotten() {
    let watches = Watches::default();
    let first = watches.hold(NODE, at(0));
    let patience = u64::try_from(PATIENCE.as_millis()).unwrap();
    let placed = watches.place((NODE, first), (Number::new(1), of(&["a"])), &newest(0));
    assert_eq!(placed, Placed::Watching);
    assert_eq!(watches.hold(NODE, at(patience - 1)), first);
    write(&watches, 2 * patience - 2, &["b"]);
    assert_eq!(watches.0.lock().watches.len(), 1);
    write(&watches, 2 * patience, &["b"]);
    assert!(watches.noting(Version::new(9)).is_none(), "no one is left");
    assert_eq!(watches.0.lock().watches.len(), 0);
    let next = watches.hold(NODE, at(2 * patience));
    assert_ne!(next, first);
    let late = watches.place((NODE, first), (Number::new(2), of(&["a"])), &newest(0));
    assert_eq!(late, Placed::Changed, "it began in another reign");
    // What it heard in the reign before counts for nothing.
    let words = watches.words(NODE, (first, Heard::new(9)), at(2 * patience));
    assert_eq!((words.reign, words.heard), (next, Heard::new(0)));
}

#[tokio::test]
async fn who_waits_is_rung() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    let bell = watches.bell(NODE, at(0));
    let _placed = watches.place((NODE, reign), (Number::new(1), of(&["a"])), &newest(0));
    write(&watches, 1, &["b"]);
    let rung = tokio::time::timeout(Duration::from_millis(5), bell.notified()).await;
    assert!(rung.is_err(), "nothing to say");
    write(&watches, 2, &["a"]);
    bell.notified().await;
    watches.lose();
    bell.notified().await;
    assert_ne!(watches.hold(NODE, at(0)), reign);
    assert_eq!(watches.0.lock().watches.len(), 0);
}

#[test]
fn a_shard_watches_no_more_than_it_can() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    let long = "a".repeat(MOST_BYTES.div_euclid(8));
    let mut placed = Vec::new();
    for number in 0..5 {
        let key = format!("{long}{number}");
        placed.push(watches.place(
            (NODE, reign),
            (Number::new(number), of(&[&key])),
            &newest(0),
        ));
    }
    let mut full = vec![Placed::Watching; 3];
    full.extend([Placed::Full; 2]);
    assert_eq!(placed, full);
    watches.leave(NODE, &[Number::new(0), Number::new(9)]);
    let again = watches.place((NODE, reign), (Number::new(9), of(&[&long])), &newest(0));
    assert_eq!(again, Placed::Watching, "there is room again");
}

#[test]
fn a_shard_watches_as_much_as_it_can() {
    let reads = |length| of(&[&"a".repeat(length), "b"]);
    let size = |length| {
        let (holder, number) = (NODE, Number::new(0));
        let reads = reads(length);
        let watch = Watch {
            holder,
            number,
            reads,
        };
        watch.size()
    };
    // Each key here and in the index.
    let most = 1 + (MOST_BYTES - size(1)).div_euclid(2);
    assert_eq!(size(most), MOST_BYTES);
    let place = |length| {
        let watches = Watches::default();
        let reign = watches.hold(NODE, at(0));
        watches.place((NODE, reign), (Number::new(0), reads(length)), &newest(0))
    };
    assert_eq!(place(most), Placed::Watching);
    assert_eq!(place(most + 1), Placed::Full);
}

#[test]
fn a_replica_is_not_asked_unless_it_says_so() {
    struct Replica;
    impl Watched for Replica {}
    assert!(Arc::new(Replica).watches().is_none());
}

/// Has `watches` note that `version` changes what `changes` says.
fn note(watches: &Watches, version: u64, changes: impl FnOnce(&mut Noting<'_>)) {
    let version = Version::new(version);
    note_all(watches, version..=version, changes);
}

/// The same of `versions` together.
fn note_all(
    watches: &Watches,
    versions: RangeInclusive<Version>,
    changes: impl FnOnce(&mut Noting<'_>),
) {
    let moment = at(versions.end().get());
    let mut noting = watches.noting_all(versions).unwrap();
    changes(&mut noting);
    noting.done(moment);
}

#[test]
fn a_change_of_the_graph_is_told() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    let vertex = |node| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
    let labels = |node| GraphRead::Labels(vertex(node));
    for node in [1, 2] {
        let mut reads = Reads::default();
        reads.spots(&Spot::read_by(&labels(node)).unwrap());
        let number = Number::new(node.into());
        let placed = watches.place((NODE, reign), (number, reads), &newest(0));
        assert_eq!(placed, Placed::Watching);
    }
    note(&watches, 1, |noting| {
        noting.spots(&Spot::read_by(&labels(2)).unwrap());
    });
    assert_eq!(heard(&watches, reign, 0), [(2, 1)]);
    let mut late = Reads::default();
    late.spots(&Spot::read_by(&labels(2)).unwrap());
    let seen = Seen::new(Version::new(0), Version::new(0), |_| false);
    let placed = watches.place((NODE, reign), (Number::new(3), late), &seen);
    assert_eq!(placed, Placed::Changed);
}

#[derive(Debug, Clone)]
enum Step {
    Write(Vec<Vec<u8>>, Vec<Span>),
    Read(Vec<Vec<u8>>, Vec<Span>),
    /// Places the read before last, or so.
    Place(usize),
    Leave(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (vec(key(), 0..3), vec(span(), 0..2)).prop_map(|(keys, spans)| Step::Write(keys, spans)),
        3 => (vec(key(), 0..3), vec(span(), 0..2)).prop_map(|(keys, spans)| Step::Read(keys, spans)),
        3 => (0_usize..3).prop_map(Step::Place),
        1 => (0_usize..3).prop_map(Step::Leave),
    ]
}

fn reads_of(keys: &[Vec<u8>], spans: &[Span]) -> Reads {
    let mut reads = Reads::default();
    for key in keys {
        reads.key(key);
    }
    for span in spans {
        reads.keys(Bound::Included(span.start()), span.end().bound());
    }
    reads
}

proptest! {
    /// Whoever asks for what it read to be watched learns of the first write
    /// to it since, whenever it asks, and of nothing else.
    #[test]
    fn no_change_is_missed_and_none_made_up(steps in vec(step(), 1..60)) {
        let watches = Watches::default();
        let reign = watches.hold(NODE, at(0));
        let mut version = 0_u64;
        // What each version wrote, and each read with the version it saw.
        let (mut writes, mut asked) = (Vec::new(), Vec::new());
        let (mut placed, mut left) = (BTreeMap::new(), Vec::new());
        for step in steps {
            match step {
                Step::Write(keys, spans) => {
                    version = version.saturating_add(1);
                    note(&watches, version, |noting| {
                        for key in &keys {
                            noting.key(key);
                        }
                        for span in &spans {
                            noting.span(span);
                        }
                    });
                    writes.push((keys, spans));
                }
                Step::Read(keys, spans) => asked.push((version, keys, spans)),
                Step::Place(back) => {
                    let Some(number) = asked.len().checked_sub(back.saturating_add(1)) else { continue };
                    if placed.contains_key(&number) {
                        continue;
                    }
                    let (seen, keys, spans) = &asked[number];
                    let reads = reads_of(keys, spans);
                    let name = Number::new(u64::try_from(number).unwrap());
                    let came = watches.place((NODE, reign), (name, reads), &newest(*seen));
                    let _new = placed.insert(number, (came, version));
                }
                Step::Leave(back) => {
                    let Some(number) = asked.len().checked_sub(back.saturating_add(1)) else { continue };
                    watches.leave(NODE, &[Number::new(u64::try_from(number).unwrap())]);
                    if placed.contains_key(&number) {
                        left.push((number, version));
                    }
                }
            }
        }
        let mut words = Vec::new();
        for (number, (came, when)) in placed {
            let (seen, keys, spans) = &asked[number];
            let reads = reads_of(keys, spans);
            let changes = writes.iter().zip(1_u64..).filter(|((wrote, over), _)| {
                wrote.iter().any(|key| reads.looked_keys().looks_at(&key.as_slice().into()))
                    || over.iter().any(|span| reads.looked_keys().meets(&Stretch::from(span)))
            });
            let first = { changes }.map(|(_, at)| at).find(|at| at > seen);
            let is_late = first.is_some_and(|first| first <= when);
            let expected = if is_late { Placed::Changed } else { Placed::Watching };
            prop_assert_eq!(came, expected, "{}", number);
            let until = left.iter().filter(|(of, _)| *of == number);
            let until = until.map(|(_, at)| *at).min().unwrap_or(u64::MAX);
            if let Some(first) = first.filter(|first| !is_late && *first <= until) {
                words.push(Word::new(Number::new(u64::try_from(number).unwrap()), at(first)));
            }
        }
        let mut told = watches.words(NODE, (reign, Heard::default()), at(0)).words;
        told.sort_by_key(|word| word.number);
        prop_assert_eq!(told, words);
    }
}

#[test]
fn whoever_saw_only_some_of_versions_noted_together_did_not_see_what_they_changed() {
    let watches = Watches::default();
    let reign = watches.hold(NODE, at(0));
    let versions = Version::new(3)..=Version::new(5);
    note_all(&watches, versions, |noting| noting.key(b"a"));
    let place = |number, of: Reads, seen: Seen<fn(Version) -> bool>| {
        watches.place((NODE, reign), (Number::new(number), of), &seen)
    };
    let [none, all]: [fn(Version) -> bool; 2] = [|_| false, |_| true];
    let some: fn(Version) -> bool = |version| version == Version::new(5);
    let newest = Version::new(5);
    let read = |version, sees| Seen::new(Version::new(version), newest, sees);
    assert_eq!(place(1, of(&["a"]), read(5, none)), Placed::Watching);
    assert_eq!(place(2, of(&["a"]), read(2, none)), Placed::Changed);
    assert_eq!(place(3, of(&["a"]), read(4, none)), Placed::Changed, "some");
    assert_eq!(place(4, of(&["a"]), read(4, some)), Placed::Watching);
    assert_eq!(
        place(5, of(&["a"]), read(3, some)),
        Placed::Changed,
        "but 4"
    );
    assert_eq!(place(6, of(&["a"]), read(2, all)), Placed::Watching);
    assert_eq!(place(7, of(&["b"]), read(2, none)), Placed::Watching);
}
