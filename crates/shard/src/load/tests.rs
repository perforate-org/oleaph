use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use oleaph_storage::{End, Reach, Span, group};

use super::{CANDIDATES, Heat, Load, Rate, SAMPLED, WINDOW};

fn at(started: Instant, millis: u64) -> Instant {
    started.checked_add(Duration::from_millis(millis)).unwrap()
}

fn one(key: &[u8]) -> Option<Reach<'_>> {
    Reach::of([key])
}

#[test]
fn a_rate_averages_the_whole_seconds_before_now() {
    let started = Instant::now();
    let load = Load::new(started);
    // Seconds 0 to 9: 20 reads and 10 writes of 100 bytes each.
    for second in 0..WINDOW {
        for request in 0..20 {
            load.read(at(started, second * 1000 + request), None);
        }
        for request in 0..10 {
            load.wrote(at(started, second * 1000 + request), 100, None);
        }
    }
    // The second under way does not count yet.
    load.read(at(started, 10_000), None);
    assert_eq!(
        load.rate(at(started, 10_500)),
        Rate {
            reads: 20,
            writes: 10,
            bytes: 1000
        }
    );
    // Five seconds later, half the window was quiet.
    let later = load.rate(at(started, 15_000));
    assert_eq!((later.reads(), later.writes(), later.bytes()), (10, 5, 500));
    // A second counted again starts from nothing.
    load.read(at(started, 20_000), None);
    load.read(at(started, 20_001), None);
    assert_eq!(load.rate(at(started, 21_000)).reads(), 0, "rounded down");
    assert_eq!(load.rate(at(started, 30_000)), Rate::default(), "quiet");
}

#[test]
fn a_rate_is_nothing_before_a_whole_second() {
    let started = Instant::now();
    let load = Load::new(started);
    load.read(started, None);
    assert_eq!(load.rate(at(started, 999)), Rate::default());
}

/// Offers `keys` in turn, each `SAMPLED` times so that each is sampled,
/// in the window of `millis`.
fn offer(load: &Load, started: Instant, millis: u64, keys: &[&[u8]]) {
    for key in keys {
        for _ in 0..SAMPLED {
            load.wrote(at(started, millis), 1, one(key));
        }
    }
}

#[test]
fn a_shard_splits_where_its_requests_fall_evenly() {
    let started = Instant::now();
    let load = Load::new(started);
    let keys: Vec<Vec<u8>> = (b'a'..=b't').map(|byte| vec![byte]).collect();
    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    offer(&load, started, 0, &keys);
    // Until a window ends, nothing is judged.
    assert_eq!(load.split(), None);
    // Each key took a place; the requests after it in the window fell
    // before or after it. The 14th key, "n", has 13 of the second round
    // before it, and the 6 keys after it in the first round and 7 in the
    // second after it.
    offer(&load, started, 1000, &keys);
    offer(&load, started, WINDOW * 1000, &[b"a"]);
    let split = load.split().unwrap();
    assert_eq!(split.key(), b"n", "as many requests before it as after");
    assert_eq!((split.before(), split.after(), split.across()), (13, 13, 0));
    // 320 writes over the ten seconds before: 32 a second.
    let busy = load.busy(at(started, WINDOW * 1000));
    let all = Span::FULL;
    assert_eq!(busy.split_at(heat(32, 1000), &all), Some(b"n".as_slice()));
    assert_eq!(busy.split_at(heat(33, 1000), &all), None, "not busy enough");
    assert_eq!(busy.split_at(heat(1000, 1), &all), None, "it read nothing");
    let left = Span::new("", End::Before(b"n".to_vec())).unwrap();
    assert_eq!(
        busy.split_at(heat(1, 1), &left),
        None,
        "split there already"
    );
    let right = Span::new("n", End::Unbounded).unwrap();
    assert_eq!(busy.split_at(heat(1, 1), &right), None, "where it starts");
    let wide = Span::new("m", End::Unbounded).unwrap();
    assert_eq!(busy.split_at(heat(1, 1), &wide), Some(b"n".as_slice()));
}

fn heat(writes: u64, reads: u64) -> Heat {
    Heat::new(
        NonZeroU64::new(writes).unwrap(),
        NonZeroU64::new(reads).unwrap(),
    )
}

/// The load of `b` taking a place first, then `before` requests on `a`
/// and one on `c`, judged ten seconds on.
fn leaning(before: usize) -> Load {
    let started = Instant::now();
    let load = Load::new(started);
    let mut keys = vec![b"b".as_slice()];
    keys.extend(std::iter::repeat_n(b"a".as_slice(), before));
    keys.push(b"c");
    offer(&load, started, 0, &keys);
    offer(&load, started, WINDOW * 1000, &[b"a"]);
    load
}

#[test]
fn a_shard_splits_on_load_with_at_most_four_in_five_requests_on_one_side() {
    let now = |load: &Load| {
        load.busy(
            load.started
                .checked_add(Duration::from_secs(WINDOW))
                .unwrap(),
        )
    };
    let even = leaning(4);
    let split = even.split().unwrap();
    assert_eq!((split.before(), split.after(), split.across()), (4, 1, 0));
    assert_eq!(
        now(&even).split_at(heat(1, 1), &Span::FULL),
        Some(b"b".as_slice())
    );
    let lopsided = leaning(5);
    assert!(lopsided.split().is_some(), "a candidate with both sides");
    assert_eq!(
        now(&lopsided).split_at(heat(1, 1), &Span::FULL),
        None,
        "five in six on one side"
    );
    assert_eq!(Heat::default(), heat(5000, 20_000));
}

#[test]
fn a_split_puts_requests_on_both_sides_and_splits_few() {
    let started = Instant::now();
    let load = Load::new(started);
    offer(&load, started, 0, &[b"m", b"a"]);
    // Every later request spans "a" to "z": across both candidates.
    for _ in 0..SAMPLED * 4 {
        load.read(at(started, 0), Reach::of([b"a".as_slice(), b"z"]));
    }
    offer(&load, started, 0, &[b"b", b"x"]);
    offer(&load, started, WINDOW * 1000, &[b"a"]);
    let split = load.split().unwrap();
    // "a" has nothing before it; "m" has "a" and "b" before and "x" after.
    assert_eq!(split.key(), b"m");
    assert_eq!((split.before(), split.after(), split.across()), (2, 1, 4));
}

#[test]
fn one_hot_key_gives_no_split() {
    let started = Instant::now();
    let load = Load::new(started);
    offer(&load, started, 0, &[b"hot".as_slice(); 30]);
    offer(&load, started, WINDOW * 1000, &[b"hot"]);
    assert_eq!(load.split(), None, "every request on one side");
}

#[test]
fn a_window_judged_long_ago_is_forgotten() {
    let started = Instant::now();
    let load = Load::new(started);
    offer(&load, started, 0, &[b"a", b"b", b"c"]);
    offer(&load, started, WINDOW * 3000, &[b"a"]);
    assert_eq!(load.split(), None, "the window before was empty");
}

#[test]
fn a_sample_keeps_a_bounded_number_of_candidates() {
    let started = Instant::now();
    let load = Load::new(started);
    let keys: Vec<Vec<u8>> = (0..1000_u16)
        .map(|key| key.to_be_bytes().to_vec())
        .collect();
    let keys: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
    offer(&load, started, 0, &keys);
    let (held, offered, late) = {
        let sample = load.sample.lock();
        // Each key offered stays with the same chance: about half of the
        // candidates come from the later half of the keys.
        let late = sample
            .candidates
            .iter()
            .filter(|candidate| candidate.key() >= 500_u16.to_be_bytes().as_slice())
            .count();
        (sample.candidates.len(), sample.offered, late)
    };
    assert_eq!(held, CANDIDATES);
    assert_eq!(offered, 1000);
    assert!((5..=15).contains(&late), "{late} of the later keys");
}

#[test]
fn a_redis_key_splits_where_its_slot_begins() {
    let started = Instant::now();
    let load = Load::new(started);
    let foo = group::key(b"foo", b"s");
    let bar = group::key(b"bar", b"s");
    offer(&load, started, 0, &[&bar, &foo]);
    offer(&load, started, 1000, &[&bar, &foo]);
    offer(&load, started, WINDOW * 1000, &[&bar]);
    let split = load.split().unwrap();
    assert_eq!(split.key(), group::Slot::of(b"foo").start(), "foo's slot");
    let busy = load.busy(at(started, WINDOW * 1000));
    assert_eq!(busy.split(), Some(&split), "as busy tells");
    assert_eq!(busy.rate(), load.rate(at(started, WINDOW * 1000)));
}

#[test]
fn a_key_with_nothing_after_it_gives_no_split() {
    let started = Instant::now();
    let load = Load::new(started);
    // `b` becomes a candidate first; every request after it is on `a`.
    offer(&load, started, 0, &[b"b", b"a", b"a", b"a"]);
    offer(&load, started, WINDOW * 1000, &[b"a"]);
    assert_eq!(load.split(), None, "nothing falls after b");
}

#[test]
fn the_sample_picks_with_a_xorshift_generator() {
    let mut samples = super::Samples::default();
    let drawn = [samples.next(), samples.next(), samples.next()];
    assert_eq!(
        drawn,
        [
            0xDC1B_77AE_0BF3_4DAD,
            0x64F0_EEB9_026E_6076,
            0x7B07_CE91_E590_6136
        ]
    );
}

#[test]
fn a_write_weighs_four_reads() {
    assert_eq!(Rate::new(10, 5, 100).weight(), 30);
    assert_eq!(Rate::new(u64::MAX, 1, 0).weight(), u64::MAX, "saturates");
    let rate = Rate::new(1, 2, 3);
    assert_eq!((rate.reads(), rate.writes(), rate.bytes()), (1, 2, 3));
}
